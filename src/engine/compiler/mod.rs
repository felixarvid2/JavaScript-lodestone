//! Source-to-bytecode compilation with late lexical-name resolution.
//!
//! QuickJS first emits scope-variable operations, then `resolve_scope_var`
//! rewrites them after every nested function and lexical scope is known.  Its
//! `get_closure_var` helper also installs relay closure slots on intervening
//! functions.  This module keeps the same boundary in typed form: parsing emits
//! `IrOp`s into a recursive `FunctionIr` arena, identifier resolution runs
//! child-first, and only then are stack-code instructions and recursive
//! unlinked function constants produced; `register` lowers that stack code
//! into `quickjs-oxide-core` register code. The parser owns its Lexer and requests tokens
//! through fallible advances, so an error on later source cannot preempt a
//! diagnostic on the current token. Directive-prologue probes clone and seek
//! the lexer, then the committed stream is rescanned under its strict context.

pub mod lexer;
mod options;
pub use options::{CompileOptions, DEFAULT_EVAL_FILENAME, EvalCompileContext};
mod model;
mod names;
use std::sync::Arc;

use model::ir::function::FunctionTree;
#[cfg(test)]
use model::ir::function::{FunctionIrOptions, FunctionSourceInfo, SuperCapabilities};

mod parser;

use parser::context::{Parser, RootCompileContext};
#[cfg(test)]
use pseudo_binding::HOME_OBJECT_LOCAL_NAME;
#[cfg(test)]
use pseudo_binding::NEW_TARGET_LOCAL_NAME;

#[cfg(test)]
use model::bindings::BindingKind;
#[cfg(test)]
use model::bindings::BindingStorage;
use model::ir::{IrConstant, IrOp};

#[cfg(test)]
use model::scope::{IrScope, ScopeId, ScopeKind};

#[cfg(test)]
use parser::builder::FunctionBuilder;

mod resolution;
#[cfg(test)]
use resolution::ensure_closure_variable;
#[cfg(test)]
use resolution::ensure_string_constant;
use resolution::resolve_identifiers;
mod flow;
mod lowering;
mod optimize;
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) mod register;
mod relocation;
use crate::engine::api::error::{Error, ErrorKind};

#[cfg(test)]
use crate::engine::code::bytecode::DetachedBytecode;

use crate::engine::code::bytecode::{Instruction, MAX_LOCAL_SLOTS};

use crate::engine::code::debug::DebugInfoMode;
#[cfg(test)]
use crate::source::SourceOffset;

use crate::engine::code::function::UnlinkedFunction;
use crate::engine::code::function::metadata::ClosureVariableKind;
use crate::engine::code::module::UnlinkedModule;

use crate::engine::compiler::lexer::Span;
use crate::engine::value::JsString;
#[cfg(test)]
use crate::engine::value::PrimitiveValue as Value;

use crate::source::text::SourceText;
#[cfg(test)]
use lowering::lower_detached_script;
use lowering::lower_unlinked_tree;

pub(crate) mod ahead;
mod arrow;
mod buffers;
pub(crate) mod cache;
mod class;
mod destructuring;
mod function;
mod generator;
pub(crate) mod lazy;
mod module;
mod object_literal;
mod optional_chain;
mod preparse;
mod private_reference;
mod pseudo_binding;
pub(crate) mod stack_guard;
mod template;

#[cfg(test)]
use pseudo_binding::{ACTIVE_FUNCTION_LOCAL_NAME, THIS_LOCAL_NAME};

/// Compile one ECMAScript script directly to stack bytecode.
///
/// # Errors
/// Returns a syntax error for invalid source and an unsupported diagnostic for
/// grammar which has not yet reached the feature-parity implementation path.
#[cfg(test)]
pub fn compile_script(source: &str) -> Result<DetachedBytecode<Value>, Error> {
    let mut tree = Parser::parse(source, JsString::from_static(DEFAULT_EVAL_FILENAME))?;
    resolve_identifiers(&mut tree)?;
    if let Some(error) = tree.pending_unsupported.take() {
        return Err(error);
    }
    if tree.functions.len() != 1 {
        return Err(Error::unsupported(
            "nested function bytecode requires runtime publication; use Context::compile or Context::eval",
            tree.functions[1].source.span,
        ));
    }
    lower_detached_script(tree)
}

/// Compile a script into a runtime-independent draft ready for publication.
///
/// Runtime publication uses this production boundary to keep primitive
/// constants structural and to carry execution metadata into the heap node.
/// The older detached compiler result is test-only.
#[cfg_attr(not(test), allow(dead_code))]
pub fn compile_unlinked_script(source: &str) -> Result<UnlinkedFunction, Error> {
    compile_unlinked_script_with_filename(source, DEFAULT_EVAL_FILENAME, DebugInfoMode::Full)
}

pub fn compile_unlinked_script_with_filename(
    source: &str,
    filename: &str,
    debug_info: DebugInfoMode,
) -> Result<UnlinkedFunction, Error> {
    let mut tree = Parser::parse(source, JsString::try_from_utf8(filename)?)?;
    resolve_identifiers(&mut tree)?;
    if let Some(error) = tree.pending_unsupported.take() {
        return Err(error);
    }
    lower_unlinked_tree(tree, debug_info)
}

/// Reject source buffers which cannot fit QuickJS's signed debug-source
/// length before any byte-oriented carrier allocation is attempted.
pub fn validate_source_length(source_len: usize) -> Result<(), Error> {
    i32::try_from(source_len).map(|_| ()).map_err(|_| {
        Error::new(
            ErrorKind::JsInternal,
            "source is too large for QuickJS debug metadata",
        )
    })
}

/// Compile one explicitly sized Script buffer after applying QuickJS's signed
/// source-length guard, before allocating its byte-exact carrier.
#[cfg_attr(not(test), allow(dead_code))]
pub fn compile_unlinked_script_bytes_with_filename(
    source: &[u8],
    filename: &str,
    debug_info: DebugInfoMode,
) -> Result<UnlinkedFunction, Error> {
    validate_source_length(source.len())?;
    let source = SourceText::try_from_raw_bytes(source)?;
    compile_unlinked_script_source_with_filename(&source, filename, debug_info)
}

/// Parses `source` and resolves its names: with stubs in place of the
/// functions that can be compiled later, when `lazy` allows them.
fn resolved_tree<'source>(
    source: &'source SourceText,
    filename: JsString,
    debug_info: DebugInfoMode,
    context: RootCompileContext,
    lazy: bool,
) -> Result<FunctionTree<'source>, Error> {
    let function_constructor =
        matches!(&context, RootCompileContext::Eval(context) if context.function_constructor);
    // An object in the scope chain makes every name inside dynamic.
    let plain_scopes = match &context {
        RootCompileContext::Eval(context) => context.bindings.iter().all(|binding| {
            !matches!(
                binding.kind,
                ClosureVariableKind::EvalVariableObject
                    | ClosureVariableKind::ArgEvalVariableObject
                    | ClosureVariableKind::WithObject
            )
        }),
        _ => true,
    };
    let shared = (lazy && plain_scopes && debug_info != DebugInfoMode::StripDebug)
        .then(|| lazy::LazySource::new(source, &filename, debug_info));
    let parse = |context, shared| {
        let mut tree = Parser::parse_source(source, filename.clone(), context, shared)?;
        if function_constructor && let Some(function) = tree.functions.get_mut(1) {
            function.private_name_binding = false;
        }
        resolve_identifiers(&mut tree)?;
        Ok::<_, Error>(tree)
    };
    let mut tree = if shared.is_some() {
        let tree = parse(context.clone(), shared)?;
        if tree.needs_whole {
            parse(context, None)?
        } else {
            tree
        }
    } else {
        parse(context, None)?
    };
    match tree.pending_unsupported.take() {
        Some(error) => Err(error),
        None => Ok(tree),
    }
}

/// Compile one byte-exact Script carrier for the public byte-oriented
/// embedding boundary.
#[cfg_attr(not(test), allow(dead_code))]
pub fn compile_unlinked_script_source_with_filename(
    source: &SourceText,
    filename: &str,
    debug_info: DebugInfoMode,
) -> Result<UnlinkedFunction, Error> {
    compile_script_source(source, filename, debug_info, false)
}

/// The same, `lazy` allowing functions to be compiled when first called.
pub(crate) fn compile_script_source(
    source: &SourceText,
    filename: &str,
    debug_info: DebugInfoMode,
    lazy: bool,
) -> Result<UnlinkedFunction, Error> {
    let filename = JsString::try_from_utf8(filename)?;
    let context = RootCompileContext::Script;
    let tree = resolved_tree(source, filename, debug_info, context, lazy)?;
    lower_unlinked_tree(tree, debug_info)
}

/// The script `source`, from the [`cache`] if it is there.
pub(crate) fn cached_script(
    source: &[u8],
    filename: &str,
    debug_info: DebugInfoMode,
    lazy: bool,
) -> Result<Arc<UnlinkedFunction>, Error> {
    let kept = lazy && debug_info == DebugInfoMode::Full;
    if kept && let Some(script) = cache::script(source, Some(filename)) {
        return Ok(script);
    }
    if kept
        && let Some(prepared) = ahead::take_prepared(source, filename, false)
        && let cache::Compiled::Script(script) = &prepared.compiled
    {
        let compiled = prepared.compiled.clone();
        cache::keep(&prepared.source, filename, compiled, prepared.lazy.as_ref());
        return Ok(Arc::clone(script));
    }
    validate_source_length(source.len())?;
    let source = SourceText::try_from_raw_bytes(source)?;
    let name = JsString::try_from_utf8(filename)?;
    let context = RootCompileContext::Script;
    let tree = resolved_tree(&source, name, debug_info, context, lazy)?;
    let shared = tree.lazy.clone();
    let script = Arc::new(lower_unlinked_tree(tree, debug_info)?);
    if kept {
        let compiled = cache::Compiled::Script(Arc::clone(&script));
        cache::keep(&source, filename, compiled, shared.as_ref());
    }
    Ok(script)
}

/// The module `source`, from the [`cache`] if it is there, or from the tree
/// that was parsed [`ahead`].
pub(crate) fn cached_module(
    source: &[u8],
    filename: &str,
    debug_info: DebugInfoMode,
    lazy: bool,
) -> Result<Arc<UnlinkedModule>, Error> {
    let kept = lazy && debug_info == DebugInfoMode::Full;
    if kept && let Some(module) = cache::module(source, Some(filename)) {
        return Ok(module);
    }
    if kept
        && let Some(prepared) = ahead::take_prepared(source, filename, true)
        && let cache::Compiled::Module(module) = &prepared.compiled
    {
        let compiled = prepared.compiled.clone();
        cache::keep(&prepared.source, filename, compiled, prepared.lazy.as_ref());
        return Ok(Arc::clone(module));
    }
    let name = JsString::try_from_utf8(filename)?;
    let parsed = if kept {
        ahead::take(source, &name)
    } else {
        None
    };
    let (source, tree) = match parsed {
        Some(tree) => ((*tree.source).clone(), tree),
        None => {
            validate_source_length(source.len())?;
            let source = SourceText::try_from_raw_bytes(source)?;
            let context = RootCompileContext::Module;
            let tree = resolved_tree(&source, name, debug_info, context, lazy)?.into_owned();
            (source, tree)
        }
    };
    let shared = tree.lazy.clone();
    let module = Arc::new(finish_unlinked_module_tree(tree, debug_info)?);
    if kept {
        let compiled = cache::Compiled::Module(Arc::clone(&module));
        cache::keep(&source, filename, compiled, shared.as_ref());
    }
    Ok(module)
}

/// Compile one ECMAScript module into its runtime-independent module record.
#[cfg_attr(not(test), allow(dead_code))]
pub fn compile_unlinked_module_with_filename(
    source: &str,
    filename: &str,
    debug_info: DebugInfoMode,
) -> Result<UnlinkedModule, Error> {
    compile_unlinked_module_with_name(source, JsString::try_from_utf8(filename)?, debug_info)
}

/// Compile a module whose host-resolved identity may contain any ECMAScript
/// String code unit, including lone UTF-16 surrogates.
pub fn compile_unlinked_module_with_name(
    source: &str,
    name: JsString,
    debug_info: DebugInfoMode,
) -> Result<UnlinkedModule, Error> {
    let mut tree = Parser::parse_module(source, name)?;
    resolve_identifiers(&mut tree)?;
    if let Some(error) = tree.pending_unsupported.take() {
        return Err(error);
    }
    finish_unlinked_module_tree(tree, debug_info)
}

/// Compile one explicitly sized Module buffer after applying QuickJS's signed
/// source-length guard, before allocating its byte-exact carrier.
#[cfg_attr(not(test), allow(dead_code))]
pub fn compile_unlinked_module_bytes_with_name(
    source: &[u8],
    name: JsString,
    debug_info: DebugInfoMode,
) -> Result<UnlinkedModule, Error> {
    compile_module_bytes(source, name, debug_info, false)
}

/// The same, `lazy` allowing functions to be compiled when first called.
pub(crate) fn compile_module_bytes(
    source: &[u8],
    name: JsString,
    debug_info: DebugInfoMode,
    lazy: bool,
) -> Result<UnlinkedModule, Error> {
    validate_source_length(source.len())?;
    let source = SourceText::try_from_raw_bytes(source)?;
    let context = RootCompileContext::Module;
    let tree = resolved_tree(&source, name, debug_info, context, lazy)?;
    finish_unlinked_module_tree(tree, debug_info)
}

fn finish_unlinked_module_tree(
    mut tree: FunctionTree,
    debug_info: DebugInfoMode,
) -> Result<UnlinkedModule, Error> {
    let module = tree
        .module
        .take()
        .ok_or_else(|| Error::internal("module compiler produced no module record"))?;
    let has_top_level_await = tree.functions.first().is_some_and(|function| {
        function
            .ops
            .iter()
            .any(|operation| matches!(operation.op, IrOp::Bytecode(Instruction::Await)))
    });
    let function = lower_unlinked_tree(tree, debug_info)?;
    module::finish_module(function, has_top_level_await, module)
}

/// Compile one primitive-String eval as an independent synthetic root.
///
/// This deliberately does not reuse the ordinary Script root. QuickJS gives
/// eval its own body environment and, for direct eval, attaches that root to
/// the active caller's VarRefs only while publishing and executing it.
#[cfg_attr(not(test), allow(dead_code))]
pub fn compile_unlinked_eval_with_filename(
    source: &str,
    filename: &str,
    debug_info: DebugInfoMode,
    context: EvalCompileContext,
) -> Result<UnlinkedFunction, Error> {
    let mut tree = Parser::parse_eval(source, JsString::try_from_utf8(filename)?, context)?;
    resolve_identifiers(&mut tree)?;
    if let Some(error) = tree.pending_unsupported.take() {
        return Err(error);
    }
    lower_unlinked_tree(tree, debug_info)
}

/// Compile dynamic eval source whose carrier may represent lone UTF-16
/// surrogates. Public Rust `&str` compilation remains on the ordinary wrapper
/// above; only JavaScript String eval uses this reversible internal boundary.
/// `lazy` allows functions to be compiled when first called.
pub(crate) fn compile_eval_source(
    source: &SourceText,
    filename: &str,
    debug_info: DebugInfoMode,
    context: EvalCompileContext,
    lazy: bool,
) -> Result<UnlinkedFunction, Error> {
    let filename = JsString::try_from_utf8(filename)?;
    let context = RootCompileContext::Eval(context);
    let tree = resolved_tree(source, filename, debug_info, context, lazy)?;
    lower_unlinked_tree(tree, debug_info)
}

// QuickJS 2026-06-04 `JS_MAX_LOCAL_VARS` and `JS_STACK_SIZE_MAX` are both
// 65,534. Call opcodes encode one more argument count value; the resulting
// operand stack is checked against the smaller stack limit during lowering.
const MAX_LOCAL_VARIABLES: usize = MAX_LOCAL_SLOTS as usize;
const MAX_BYTECODE_STACK: usize = 65_534;
const MAX_CALL_ARGUMENTS: usize = 65_535;
// QuickJS `js_parse_program` allocates `JS_ATOM__ret_` as the first local of
// every script. Source text cannot spell this sentinel as an IdentifierName.
const EVAL_RET_LOCAL_NAME: &str = "<ret>";
// QuickJS `JS_ATOM__var_`: the null-prototype variable object used by sloppy
// direct eval. Source text cannot spell this binding identity.
const EVAL_VARIABLE_OBJECT_LOCAL_NAME: &str = "<var>";
// QuickJS `JS_ATOM__arg_var_`: the independent null-prototype variable
// object selected by sloppy direct eval while a non-simple parameter list is
// being evaluated. It remains live for the whole activation so body eval can
// consult it after the ordinary `<var>` object.
const ARG_EVAL_VARIABLE_OBJECT_LOCAL_NAME: &str = "<arg_var>";
// QuickJS `JS_ATOM__with_`: the object-environment binding owned by one
// sloppy `with` scope. Source text cannot spell this binding identity.
const WITH_OBJECT_LOCAL_NAME: &str = "<with>";
// A finally clause in script code must preserve the incoming completion value
// when it terminates normally. Keep those implementation-only save slots in
// the same explicit metadata domain as `<ret>` rather than letting an unbound
// ordinary local silently escape the scope-graph trust boundary.
const FINALLY_EVAL_RET_LOCAL_NAME: &str = "<finally-ret>";
// The synthetic locals of `using` declarations.
const DISPOSE_RECORD_LOCAL_NAME: &str = "<using>";
const DISPOSE_VALUE_LOCAL_NAME: &str = "<using-value>";
// The thrown value of a `catch` with a pattern parameter.
const CATCH_VALUE_LOCAL_NAME: &str = "<catch-value>";

thread_local! {
    /// The programs of the literals compiled last. A literal inside a lazy
    /// function is checked when it is skipped and again when it is compiled.
    static REGEXPS: std::cell::RefCell<oxide_regexp::ProgramCache> =
        const { std::cell::RefCell::new(oxide_regexp::ProgramCache::new()) };
}

/// Compiles a regular-expression literal.
fn compile_regexp(
    pattern: &[u16],
    flags: &[u16],
) -> Result<std::sync::Arc<oxide_regexp::CompiledRegExp>, oxide_regexp::CompileError> {
    REGEXPS.with_borrow_mut(|programs| programs.compile(pattern, flags))
}

#[cfg(test)]
mod tests;
