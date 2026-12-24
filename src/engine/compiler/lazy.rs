//! Lazy compilation: a function whose body the [`preparse`] walk accepts
//! becomes a stub, and is compiled when it is first called.
//!
//! The stub is a function of its own in the tree. Its code reads each name
//! the walk listed, so that identifier resolution gives it the captures the
//! whole function needs, and every function around it the relays; then the
//! reads are taken out again. What is left holds a [`LazyFunction`]: enough
//! to parse the function again, alone.
//!
//! That parse runs under a synthetic eval root whose caller's bindings are
//! the stub's captures, and gives the function a closure slot per capture in
//! the same order. The closures that exist by then fit the new code.
//!
//! A name that may resolve to an object at run time (`with`, sloppy direct
//! `eval`) has more to it than a capture. A tree where a stub reads one is
//! compiled again without stubs.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use crate::engine::api::error::Error;
use crate::engine::code::bytecode::{DefineMethodKind, Instruction};
use crate::engine::code::debug::DebugInfoMode;
use crate::engine::code::function::UnlinkedFunction;
use crate::engine::code::function::metadata::{
    ClosureSource, ClosureVariable, ClosureVariableKind, ClosureVariableName, EvalRootBinding,
    FunctionKind as BytecodeFunctionKind,
};
use crate::engine::compiler::EvalCompileContext;
use crate::engine::compiler::arrow::ArrowHead;
use crate::engine::compiler::function::{FunctionDefinitionHeader, FunctionDefinitionOptions};
use crate::engine::compiler::lexer::{LexContext, Position, Punctuator, Span, TokenKind};
use crate::engine::compiler::lowering::lower_subtree;
use crate::engine::compiler::model::ir::function::{
    FunctionIrOptions, FunctionKind, FunctionSourceInfo, FunctionTree, ParentLink,
    SuperCapabilities,
};
use crate::engine::compiler::model::ir::{
    FunctionId, IdentifierAccess, IrConstant, IrOp, SpannedIrOp,
};
use crate::engine::compiler::parser::builder::FunctionBuilder;
use crate::engine::compiler::parser::context::{Parser, RootCompileContext};
use crate::engine::compiler::parser::diagnostics::source_offset;
use crate::engine::compiler::preparse::{self, Bodies, Body, Head, Lists, Shape};
use crate::engine::compiler::pseudo_binding::THIS_LOCAL_NAME;
use crate::engine::compiler::resolution::{ensure_string_constant, resolve_identifiers};
use crate::engine::value::{JsString, PrimitiveValue};
use crate::source::SourceOffset;
use crate::source::coordinates::LineColumn;
use crate::source::text::SourceText;
use oxide_core::FxHashSet;

/// Whether every function that can be lazy is.
const STRESS: bool = cfg!(feature = "lazy-stress");

/// What the lazy functions of one source share.
#[derive(Debug)]
pub(crate) struct LazySource {
    source: SourceText,
    filename: JsString,
    debug_info: DebugInfoMode,
    bodies: Mutex<Bodies>,
    lists: Mutex<Lists>,
    /// Whether the functions compiled stay with their stubs.
    kept: AtomicBool,
    /// The source's coordinate checkpoints.
    pub(super) checkpoints: OnceLock<Arc<[LineColumn]>>,
}

impl LazySource {
    pub(super) fn new(
        source: &SourceText,
        filename: &JsString,
        debug_info: DebugInfoMode,
    ) -> Arc<Self> {
        Arc::new(Self {
            source: source.clone(),
            filename: filename.clone(),
            debug_info,
            bodies: Mutex::default(),
            lists: Mutex::default(),
            kept: AtomicBool::new(false),
            checkpoints: OnceLock::new(),
        })
    }

    pub(super) fn keep_functions(&self) {
        self.kept.store(true, Ordering::Relaxed);
    }

    pub(super) fn rename(&mut self, filename: JsString) {
        self.filename = filename;
    }
}

/// How a stub's function is parsed again.
#[derive(Clone, Copy, Debug)]
pub(super) enum LazyKind {
    Function {
        options: FunctionDefinitionOptions,
        /// Where the function's name is.
        name: Option<Position>,
    },
    Arrow {
        head: ArrowHead,
        execution_kind: BytecodeFunctionKind,
    },
}

/// A stub in the tree.
#[derive(Clone, Copy, Debug)]
pub(super) struct LazyStub {
    kind: LazyKind,
    /// Where the parameters start.
    parameters: Position,
    span: Span,
    /// The context around the function.
    context: LexContext,
    length: u16,
}

/// A function that is not compiled yet.
#[derive(Debug)]
pub(crate) struct LazyFunction {
    shared: Arc<LazySource>,
    stub: LazyStub,
    /// The stub's captures; `None` for a global, read by its name.
    captures: Box<[Option<EvalRootBinding<JsString>>]>,
    /// Which captures are initialized wherever the function is created, set
    /// when the code around it is lowered.
    initialized: OnceLock<Box<[bool]>>,
    /// The function, if another runtime may want it.
    compiled: OnceLock<Arc<UnlinkedFunction>>,
}

impl LazyFunction {
    pub(crate) fn length(&self) -> u16 {
        self.stub.length
    }

    pub(crate) fn set_initialized(&self, captures: &[bool]) {
        // Lowering the tree again finds the same.
        let _ = self.initialized.set(captures.into());
    }

    pub(crate) fn initialized(&self) -> &[bool] {
        self.initialized.get().map_or(&[], |captures| captures)
    }
}

impl<'source> Parser<'source> {
    /// The walk's answer for the function whose parameters are next, if it
    /// is to be lazy.
    pub(super) fn lazy_function_ahead(
        &self,
        function_span: Span,
        context: LexContext,
        options: FunctionDefinitionOptions,
        header_name: Option<(&str, usize, bool)>,
    ) -> Option<Arc<Body>> {
        if options.class_constructor {
            return None;
        }
        // A name that strict code may not have.
        if header_name
            .is_some_and(|(name, _, reserved)| reserved || matches!(name, "eval" | "arguments"))
        {
            return None;
        }
        let shape = match options.object_method_kind {
            None => Shape::Function,
            Some(DefineMethodKind::Method) => Shape::Method,
            Some(DefineMethodKind::Getter) => Shape::Getter,
            Some(DefineMethodKind::Setter) => Shape::Setter,
        };
        let own = header_name
            .filter(|_| options.private_name_binding)
            .map(|(_, start, _)| start);
        let source = self.lexer.source();
        self.lazy_ahead(
            function_span,
            context,
            Head::Function {
                shape,
                asynchronous: matches!(
                    options.execution_kind,
                    BytecodeFunctionKind::Async | BytecodeFunctionKind::AsyncGenerator
                ),
                generator: matches!(
                    options.execution_kind,
                    BytecodeFunctionKind::Generator | BytecodeFunctionKind::AsyncGenerator
                ),
                own: own
                    .zip(header_name)
                    .map(|(start, (name, ..))| (&source[start..start + name.len()], start)),
            },
        )
    }

    /// The same for an arrow function.
    pub(super) fn lazy_arrow_ahead(
        &self,
        function_span: Span,
        context: LexContext,
        asynchronous: bool,
    ) -> Option<Arc<Body>> {
        let parent = &self.functions[self.current_function];
        if parent.super_call_allowed || parent.arguments_forbidden {
            return None;
        }
        self.lazy_ahead(function_span, context, Head::Arrow { asynchronous })
    }

    fn lazy_ahead(
        &self,
        function_span: Span,
        context: LexContext,
        head: Head<'source>,
    ) -> Option<Arc<Body>> {
        let lazy = self.lazy.as_ref()?;
        if self.whole_first && self.functions.len() == 1 {
            return None;
        }
        let source = self.lexer.source();
        if !STRESS && called_at_once(&source[..function_span.start.byte_offset]) {
            return None;
        }
        let body = preparse::walk(
            &self.lexer,
            &mut lazy.bodies.lock().unwrap_or_else(PoisonError::into_inner),
            &mut lazy.lists.lock().unwrap_or_else(PoisonError::into_inner),
            self.current().span.start,
            context,
            head,
        )?;
        // `function () { … }(` calls it too.
        if !STRESS && source[body.end.byte_offset + 1..].starts_with('(') {
            return None;
        }
        Some(body)
    }

    /// Adds the stub of the function the walk answered `body` for, and moves
    /// past the function.
    pub(super) fn parse_lazy_function(
        &mut self,
        body: &Body,
        kind: LazyKind,
        function_span: Span,
        context: LexContext,
    ) -> Result<FunctionId, Error> {
        let parent = self.current_function;
        let child = self.functions.len();
        let source = self.lexer.source();
        let (function_kind, execution_kind) = match kind {
            LazyKind::Function { options, .. } => (options.kind, options.execution_kind),
            LazyKind::Arrow { execution_kind, .. } => (FunctionKind::Arrow, execution_kind),
        };
        let end = SourceOffset::try_from_usize(body.end.byte_offset + 1)
            .map_err(|error| Error::internal(error.to_string()))?;
        let mut function = FunctionBuilder::new(
            Some(ParentLink {
                function: parent,
                definition_scope: self.functions[parent].context.current_scope,
            }),
            function_kind,
            FunctionSourceInfo {
                span: function_span,
                definition: source_offset(function_span)?,
                range: Some(source_offset(function_span)?..end),
            },
            FunctionIrOptions {
                function_name: None,
                private_name_binding: false,
                class_constructor: false,
                derived_class_constructor: false,
                defined_argument_count: 0,
                has_simple_parameter_list: true,
                rest_parameter: None,
                parameters: Vec::new(),
                strict: body.strict,
                super_capabilities: SuperCapabilities::NONE,
            },
            &mut self.names,
        )?;
        function.execution_kind = execution_kind;
        function.context.in_function_body = true;
        let scope = function.context.current_scope;
        let names = body
            .free
            .iter()
            .map(|&(start, len)| &source[start as usize..(start + len) as usize])
            .chain(body.this.then_some(THIS_LOCAL_NAME));
        for name in names {
            let name = self.names.intern(name);
            let span = function.operands.add_span(function_span)?;
            for op in [
                IrOp::Identifier {
                    name,
                    span,
                    scope,
                    access: IdentifierAccess::GetOrUndefined,
                },
                IrOp::Bytecode(Instruction::Drop),
            ] {
                function.ops.push(SpannedIrOp { op, pc_site: None });
            }
        }
        function.lazy = Some(Box::new(LazyStub {
            kind,
            parameters: self.current().span.start,
            span: function_span,
            context,
            length: body.length,
        }));
        self.functions.push(function);
        self.lookahead_invalidate_from(self.current().span.start.byte_offset);
        self.lexer.seek(body.end);
        self.lexer.set_context(context);
        self.advance()?;
        self.expect_punctuator(Punctuator::RightBrace)?;
        self.functions[child].finish_parsing()?;
        Ok(child)
    }
}

/// Whether the function that starts after `before` is about to be called:
/// it follows a `(` that is no call's, or an operator that only makes a
/// declaration an expression.
fn called_at_once(before: &str) -> bool {
    let before = before.trim_ascii_end();
    let Some(outside) = before.strip_suffix('(') else {
        return before.ends_with(['!', '~']);
    };
    let outside = outside.trim_ascii_end();
    let word = outside
        .rfind(|c: char| !(c == '$' || c == '_' || c.is_alphanumeric()))
        .map_or(outside, |at| {
            &outside[at + outside[at..].chars().next().map_or(0, char::len_utf8)..]
        });
    if word.is_empty() {
        !outside.ends_with([')', ']'])
    } else {
        matches!(
            word,
            "return"
                | "void"
                | "typeof"
                | "case"
                | "in"
                | "of"
                | "else"
                | "do"
                | "yield"
                | "await"
                | "throw"
        )
    }
}

/// Takes the reads out of the stub `function`, whose identifiers are
/// resolved. Returns `false` when one of them has no plain capture.
pub(super) fn finish_stub(tree: &mut FunctionTree, function: FunctionId) -> Result<bool, Error> {
    let ir = &mut tree.functions[function];
    let dynamic = ir
        .ops
        .iter()
        .any(|operation| matches!(operation.op, IrOp::DynamicIdentifier { .. }));
    if dynamic {
        return Ok(false);
    }
    ir.ops.truncate(1);
    Ok(true)
}

/// The stub as its unit keeps it.
pub(super) fn lazy_function(
    shared: &Arc<LazySource>,
    stub: LazyStub,
    variables: &[ClosureVariable],
    constants: &[IrConstant],
) -> Result<Arc<LazyFunction>, Error> {
    let captures = variables
        .iter()
        .map(|variable| {
            if matches!(
                variable.source,
                ClosureSource::Global
                    | ClosureSource::GlobalDeclaration
                    | ClosureSource::ParentGlobal(_)
            ) {
                return Ok(None);
            }
            let ClosureVariableName::Constant(name) = variable.name else {
                return Err(Error::internal("a lazy function's capture has no name"));
            };
            let Some(IrConstant::Primitive(PrimitiveValue::String(name))) =
                constants.get(name as usize)
            else {
                return Err(Error::internal("a capture's name is not a string"));
            };
            Ok(Some(EvalRootBinding {
                name: name.clone(),
                scope: 0,
                is_lexical: variable.is_lexical,
                is_const: variable.is_const,
                kind: variable.kind,
                is_catch_parameter: false,
            }))
        })
        .collect::<Result<_, _>>()?;
    Ok(Arc::new(LazyFunction {
        shared: Arc::clone(shared),
        stub,
        captures,
        initialized: OnceLock::new(),
        compiled: OnceLock::new(),
    }))
}

/// Parses `lazy`'s function, the second function of its parser.
fn parse_lazy<'a>(
    lazy: &'a LazyFunction,
    thorough: bool,
    kept: &FxHashSet<usize>,
) -> Result<Parser<'a>, Error> {
    let shared = &lazy.shared;
    // A global keeps its place among the captures under a name no source
    // has.
    let bindings = lazy
        .captures
        .iter()
        .map(|capture| {
            capture.clone().unwrap_or_else(|| EvalRootBinding {
                name: JsString::from_static("<global>"),
                scope: 0,
                is_lexical: false,
                is_const: false,
                kind: ClosureVariableKind::Normal,
                is_catch_parameter: false,
            })
        })
        .collect();
    let stub = lazy.stub;
    let mut parser = Parser::root(
        shared.source.carrier(),
        Some(&shared.source),
        RootCompileContext::Eval(EvalCompileContext::direct(false, bindings)),
        Some(stub.parameters),
    )?;
    parser.lazy = Some(Arc::clone(shared));
    parser.lookahead.get_mut().thorough = thorough;
    parser.block_functions.kept = kept.clone();
    parser.whole_first = true;
    parser.functions[0].strict = stub.context.strict;
    match stub.kind {
        LazyKind::Function { options, name } => {
            let name = name
                .map(|start| {
                    let mut lexer = parser.lexer.clone();
                    lexer.seek(start);
                    let token = lexer
                        .next_token()
                        .map_err(|_| Error::internal("a lazy function lost its name"))?;
                    let TokenKind::Identifier(name) = token.kind else {
                        return Err(Error::internal("a lazy function lost its name"));
                    };
                    Ok((name, token.span))
                })
                .transpose()?;
            parser.relex_current_with_context(stub.context)?;
            parser.parse_function_definition_tail_with_options(
                FunctionDefinitionHeader {
                    span: stub.span,
                    name,
                    execution_kind: options.execution_kind,
                    parent_context: stub.context,
                },
                options,
            )?;
        }
        LazyKind::Arrow {
            head,
            execution_kind,
        } => {
            parser.relex_current_with_context(stub.context)?;
            parser.parse_arrow_function_with_kind(head, stub.span, stub.context, execution_kind)?;
            parser.functions[0].ops.truncate(1);
        }
    }
    for instruction in [Instruction::Undefined, Instruction::Return] {
        parser.emit_instruction(instruction)?;
    }
    Ok(parser)
}

/// A stub's function.
pub(crate) fn compile_lazy_function(lazy: &LazyFunction) -> Result<Arc<UnlinkedFunction>, Error> {
    if let Some(function) = lazy.compiled.get() {
        return Ok(Arc::clone(function));
    }
    let function = Arc::new(compile(lazy)?);
    if lazy.shared.kept.load(Ordering::Relaxed) {
        let _ = lazy.compiled.set(Arc::clone(&function));
    }
    Ok(function)
}

/// Compiles a stub's function, the only child of its tree's root.
fn compile(lazy: &LazyFunction) -> Result<UnlinkedFunction, Error> {
    let shared = &lazy.shared;
    let mut kept = FxHashSet::default();
    let parser = loop {
        // The first parse can take a pattern for a literal.
        let mut parser =
            parse_lazy(lazy, false, &kept).or_else(|_| parse_lazy(lazy, true, &kept))?;
        if parser.block_functions.conflicts.is_empty() {
            break parser;
        }
        // Each round finds declarations no earlier one did.
        kept.extend(core::mem::take(&mut parser.block_functions.conflicts));
    };
    let mut tree = parser.into_tree(Some(&shared.source), shared.filename.clone())?;
    let function = &mut tree.functions[1];
    for (index, capture) in lazy.captures.iter().enumerate() {
        let index = index as u16;
        let variable = match capture {
            Some(binding) => ClosureVariable {
                source: ClosureSource::ParentClosure(index),
                name: ClosureVariableName::Constant(ensure_string_constant(
                    function,
                    binding.name.clone(),
                )?),
                is_lexical: binding.is_lexical,
                is_const: binding.is_const,
                kind: binding.kind,
            },
            // Never found: a global is looked up by its root's index, and
            // the root has no such.
            None => ClosureVariable {
                source: ClosureSource::ParentGlobal(u16::MAX),
                name: ClosureVariableName::None,
                is_lexical: false,
                is_const: false,
                kind: ClosureVariableKind::Normal,
            },
        };
        crate::engine::compiler::resolution::push_closure_variable(function, variable)?;
    }
    tree.part = tree.functions[1]
        .source
        .range
        .as_ref()
        .map(|range| range.start.as_usize()..range.end.as_usize());
    resolve_identifiers(&mut tree)?;
    if tree.needs_whole {
        return Err(Error::internal("a lazy function reads a dynamic name"));
    }
    if let Some(error) = tree.pending_unsupported.take() {
        return Err(error);
    }
    lower_subtree(tree, shared.debug_info, 1)
}
