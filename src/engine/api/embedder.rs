//! The front end over a bare [`oxide_core::Runtime`], for an embedding layer
//! that is not [`core`](super::core).

use oxide_core::vm::compile::CompileError;
use oxide_core::vm::module::ModuleSource;
use oxide_core::{NativeCx, ObjectId, Runtime};

use super::core::compile::{self, ModuleCompileError, ScriptCompileError};
use crate::engine::code::debug::DebugInfoMode;

/// The bytes of source from which a script's code is kept as long as the
/// runtime. Kept code is called faster; a shorter script (a timer's string,
/// a `javascript:` link) may come again and again, and is let go of.
const KEPT: usize = 1024;

/// Gives `runtime` the compiler that `eval` and the `Function` constructors
/// use.
pub fn install(runtime: &mut Runtime) {
    runtime.set_compiler(compile::compile_for_core);
}

/// Lets scripts recurse as far as the calling thread's stack goes. Call it
/// before an entry from the outside.
pub fn enter(runtime: &mut Runtime) {
    runtime.set_native_stack_budget(super::core::runtime::native_stack_budget());
}

/// Keeps the scripts and modules that this thread compiles, for as long as
/// the partition stays the same: the site in a tab. `None` keeps nothing, as
/// it is at the start.
pub fn partition_code_cache(partition: Option<&str>) {
    crate::engine::compiler::cache::set_partition(partition);
}

/// The function of the script `source`, to be called with the global object
/// as `this`. It is unrooted.
pub fn compile_script(
    cx: &mut NativeCx<'_>,
    source: &[u8],
    filename: &str,
) -> Result<ObjectId, CompileError> {
    let mut compiler = cx.compiler(source.len() < KEPT);
    match compile::compile_script(&mut compiler, source, filename, DebugInfoMode::Full, true) {
        Ok(lowered) => Ok(lowered.function),
        Err(ScriptCompileError::Front(error)) => {
            Err(compile::front_compile_error(&error, source, filename))
        }
        Err(ScriptCompileError::Lower(error)) => {
            Err(compile::lower_compile_error(&compiler, error))
        }
    }
}

/// The module `source`, whose code names itself `filename`. Its function is
/// unrooted.
pub fn compile_module(
    cx: &mut NativeCx<'_>,
    source: &[u8],
    filename: &str,
) -> Result<ModuleSource, CompileError> {
    let mut compiler = cx.compiler(source.len() < KEPT);
    match compile::compile_module(&mut compiler, filename, source, DebugInfoMode::Full) {
        Ok((module, _)) => Ok(module),
        Err(ModuleCompileError::Front(error)) => {
            Err(compile::front_compile_error(&error, source, filename))
        }
        Err(ModuleCompileError::Core(error)) => Err(error),
    }
}

/// The text of a JSON module.
pub fn json_module(units: Vec<u16>) -> ModuleSource {
    ModuleSource::Json(oxide_core::vm::module::JsonText {
        units,
        ..Default::default()
    })
}

/// A module's static imports and re-exports: each specifier with its
/// attributes. The work done for it is kept for [`compile_module`].
pub fn module_requests(
    source: &[u8],
) -> Result<Vec<oxide_core::vm::module::ModuleRequest>, CompileError> {
    let requests = crate::engine::compiler::ahead::module_requests(source)
        .map_err(|error| compile::front_compile_error(&error, source, "<module>"))?;
    Ok(crate::engine::compiler::register::module_requests(
        &requests,
    ))
}
