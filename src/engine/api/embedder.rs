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

/// Keeps the scripts and modules that this thread compiles for the next time
/// it is in the same partition: the site in a tab. The ones used last stay,
/// up to 16 MiB of source. `None` finds and keeps nothing, as it is at the
/// start.
pub fn partition_code_cache(partition: Option<&str>) {
    crate::engine::compiler::cache::set_partition(partition);
}

/// What the scripts of a thread are kept in ([`partition_code_cache`]), for
/// other threads to look into.
#[derive(Clone)]
pub struct CodeCache(crate::engine::compiler::cache::Kept);

impl CodeCache {
    /// What the thread this is called on keeps for the partition it is in.
    pub fn here() -> Self {
        Self(crate::engine::compiler::cache::Kept::here())
    }
}

impl std::fmt::Debug for CodeCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CodeCache")
    }
}

/// A script or a module without a runtime yet: what is left to do is little.
/// Any thread can prepare one.
pub struct Prepared(crate::engine::compiler::ahead::Prepared);

impl Prepared {
    /// The script `source`, for a thread whose cache is `known`. `None` if it
    /// is in there, or if [`compile_script`] is to report what is wrong with
    /// it (or finds room for it on a larger stack).
    pub fn script(source: &[u8], filename: &str, known: &CodeCache) -> Option<Self> {
        Self::new(source, filename, false, known)
    }

    /// The same for [`module_requests`] and [`compile_module`].
    pub fn module(source: &[u8], filename: &str, known: &CodeCache) -> Option<Self> {
        Self::new(source, filename, true, known)
    }

    fn new(source: &[u8], filename: &str, module: bool, known: &CodeCache) -> Option<Self> {
        if known.0.has(source, filename, module) {
            return None;
        }
        crate::engine::compiler::ahead::Prepared::new(source, filename, module)
            .ok()
            .map(Self)
    }

    /// Hands it to the compiler of this thread, for the next time it is to
    /// compile this text by this name.
    pub fn keep(self) {
        self.0.keep();
    }

    /// How many this thread was given to keep, and how many of them it has
    /// compiled since.
    pub fn counts() -> (u64, u64) {
        crate::engine::compiler::ahead::counts()
    }
}

/// Whether this thread compiles the script or module `source` without parsing
/// it, whatever its name: it was given one that is [`Prepared`], or has it in
/// its [`CodeCache`].
pub fn is_parsed(source: &[u8], module: bool) -> bool {
    crate::engine::compiler::ahead::is_parsed(source, module)
}

impl std::fmt::Debug for Prepared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Prepared")
    }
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
