//! Recently compiled programs, by pattern and flags.
//!
//! A page's literal is compiled where it is first skipped over, where it is
//! parsed and where it runs; the same patterns come back with every copy of a
//! library, and with every function that builds its pattern on each call.

use alloc::{collections::BTreeMap, sync::Arc, vec::Vec};

use crate::{CompileError, CompiledRegExp, compile};

/// A cache starts over when it holds this many programs.
const PROGRAMS: usize = 128;
/// The longest pattern and the largest program it keeps: about 1 MiB in all.
const PATTERN_UNITS: usize = 1024;
const PROGRAM_BYTES: usize = 8 * 1024;

#[derive(Debug, Default)]
pub struct ProgramCache {
    /// By the flags' length, the flags and the pattern, in UTF-16 units.
    programs: BTreeMap<Vec<u16>, Arc<CompiledRegExp>>,
}

fn key(pattern: &[u16], flags: &[u16]) -> Vec<u16> {
    let mut key = Vec::with_capacity(1 + flags.len() + pattern.len());
    key.push(flags.len() as u16);
    key.extend_from_slice(flags);
    key.extend_from_slice(pattern);
    key
}

impl ProgramCache {
    pub const fn new() -> ProgramCache {
        ProgramCache {
            programs: BTreeMap::new(),
        }
    }

    /// [`compile`], or the program it gave before.
    pub fn compile(
        &mut self,
        pattern: &[u16],
        flags: &[u16],
    ) -> Result<Arc<CompiledRegExp>, CompileError> {
        if pattern.len() > PATTERN_UNITS || flags.len() > PATTERN_UNITS {
            return compile(pattern, flags).map(Arc::new);
        }
        let key = key(pattern, flags);
        if let Some(program) = self.programs.get(&key) {
            return Ok(program.clone());
        }
        let program = Arc::new(compile(pattern, flags)?);
        self.keep(key, program.clone());
        Ok(program)
    }

    /// Keeps `program`, which [`compile`] gave for `pattern` and `flags`.
    pub fn insert(&mut self, pattern: &[u16], flags: &[u16], program: Arc<CompiledRegExp>) {
        if pattern.len() <= PATTERN_UNITS && flags.len() <= PATTERN_UNITS {
            self.keep(key(pattern, flags), program);
        }
    }

    fn keep(&mut self, key: Vec<u16>, program: Arc<CompiledRegExp>) {
        if program.owned_bytes() > PROGRAM_BYTES {
            return;
        }
        if self.programs.len() >= PROGRAMS {
            self.programs.clear();
        }
        self.programs.insert(key, program);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn units(text: &str) -> Vec<u16> {
        text.encode_utf16().collect()
    }

    #[test]
    fn keeps_programs_apart_by_flags_and_forgets_when_full() {
        let mut cache = ProgramCache::new();
        let plain = cache.compile(&units("ga"), &units("")).unwrap();
        let global = cache.compile(&units("a"), &units("g")).unwrap();
        assert!(!Arc::ptr_eq(&plain, &global));
        assert!(Arc::ptr_eq(
            &plain,
            &cache.compile(&units("ga"), &units("")).unwrap()
        ));
        assert!(cache.compile(&units("("), &[]).is_err());
        assert!(cache.compile(&units("a"), &units("gg")).is_err());
        for index in 0..PROGRAMS {
            let pattern = units(&alloc::format!("x{index}"));
            cache.compile(&pattern, &[]).unwrap();
        }
        assert!(cache.programs.len() <= PROGRAMS);
        assert!(!Arc::ptr_eq(
            &plain,
            &cache.compile(&units("ga"), &units("")).unwrap()
        ));
    }
}
