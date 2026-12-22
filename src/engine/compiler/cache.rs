//! The compiled scripts and modules of one site.
//!
//! Its pages mostly run the same scripts. The front end's result does not
//! depend on the runtime, so a second page, a reload or a frame lowers what
//! the first one parsed. The functions compiled at their first call are kept
//! with the script they are in.
//!
//! How long a script takes to compile tells whether it was here, so what one
//! partition compiled is there for that partition alone. The cache is off
//! until the embedder names one.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, PoisonError};

use crate::engine::code::function::UnlinkedFunction;
use crate::engine::code::module::UnlinkedModule;
use crate::source::text::SourceText;

use super::lazy::LazySource;

/// The bytes of source that may be kept.
const KEPT_BYTES: usize = 16 << 20;
/// The shortest source that is kept: a script made up for one use is short.
const SHORTEST: usize = 512;

#[derive(Clone)]
pub(super) enum Compiled {
    Script(Arc<UnlinkedFunction>),
    Module(Arc<UnlinkedModule>),
}

struct Entry {
    partition: Arc<str>,
    source: SourceText,
    name: Box<str>,
    compiled: Compiled,
}

#[derive(Default)]
struct Cache {
    partition: Option<Arc<str>>,
    /// The one used last is at the back.
    entries: VecDeque<Entry>,
    bytes: usize,
}

thread_local! {
    static CACHE: CodeCache = CodeCache::default();
}

/// The cache of one thread.
#[derive(Clone, Default)]
struct CodeCache(Arc<Mutex<Cache>>);

/// One partition of a thread's cache. Another thread that compiles for it
/// asks here first.
#[derive(Clone)]
pub(crate) struct Kept {
    cache: CodeCache,
    partition: Option<Arc<str>>,
}

impl Kept {
    /// The partition set on the thread this is called on.
    pub(crate) fn here() -> Self {
        Self {
            cache: CACHE.with(Clone::clone),
            partition: partition(),
        }
    }

    pub(crate) fn has(&self, source: &[u8], name: &str, module: bool) -> bool {
        let same = |entry: &Entry| {
            matches!(entry.compiled, Compiled::Module(_)) == module && *entry.name == *name
        };
        let partition = self.partition.as_deref();
        self.cache
            .with(|cache| cache.find(partition, source, same).is_some())
    }
}

impl CodeCache {
    fn with<R>(&self, then: impl FnOnce(&mut Cache) -> R) -> R {
        then(&mut self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

fn with_cache<R>(then: impl FnOnce(&mut Cache) -> R) -> R {
    CACHE.with(|cache| cache.with(then))
}

/// The partition set on this thread.
pub(super) fn partition() -> Option<Arc<str>> {
    with_cache(|cache| cache.partition.clone())
}

/// Finds and keeps what is compiled from now on for `partition`, or nothing
/// for `None`.
pub(crate) fn set_partition(partition: Option<&str>) {
    with_cache(|cache| {
        if cache.partition.as_deref() != partition {
            cache.partition = partition.map(Arc::from);
        }
    });
}

impl Cache {
    fn find(
        &mut self,
        partition: Option<&str>,
        source: &[u8],
        wanted: impl Fn(&Entry) -> bool,
    ) -> Option<&Entry> {
        let partition = partition?;
        let same = |entry: &Entry| {
            wanted(entry) && *entry.partition == *partition && entry.source.raw_bytes() == source
        };
        let index = self.entries.iter().rposition(same)?;
        let entry = self.entries.remove(index)?;
        self.entries.push_back(entry);
        self.entries.back()
    }

    fn keep(&mut self, entry: Entry) {
        self.bytes += entry.source.raw_bytes().len();
        self.entries.push_back(entry);
        while self.bytes > KEPT_BYTES
            && let Some(oldest) = self.entries.pop_front()
        {
            self.bytes -= oldest.source.raw_bytes().len();
        }
    }
}

pub(super) fn script(source: &[u8], name: &str) -> Option<Arc<UnlinkedFunction>> {
    with_cache(|cache| {
        let script = |entry: &Entry| matches!(entry.compiled, Compiled::Script(_));
        let partition = cache.partition.clone();
        let named = |entry: &Entry| script(entry) && *entry.name == *name;
        let entry = cache.find(partition.as_deref(), source, named)?;
        match &entry.compiled {
            Compiled::Script(script) => Some(Arc::clone(script)),
            Compiled::Module(_) => None,
        }
    })
}

/// The module `source`, under any name when `name` does not matter.
pub(super) fn module(source: &[u8], name: Option<&str>) -> Option<Arc<UnlinkedModule>> {
    with_cache(|cache| {
        let module = |entry: &Entry| matches!(entry.compiled, Compiled::Module(_));
        let named = |entry: &Entry| name.is_none_or(|name| *entry.name == *name);
        let partition = cache.partition.clone();
        let wanted = |entry: &Entry| module(entry) && named(entry);
        let entry = cache.find(partition.as_deref(), source, wanted)?;
        match &entry.compiled {
            Compiled::Module(module) => Some(Arc::clone(module)),
            Compiled::Script(_) => None,
        }
    })
}

/// Keeps `compiled`, which was made from `source`. `lazy` is what its
/// functions share, if some wait for their first call.
pub(super) fn keep(
    source: &SourceText,
    name: &str,
    compiled: Compiled,
    lazy: Option<&Arc<LazySource>>,
) {
    let size = source.raw_bytes().len();
    if !(SHORTEST..=KEPT_BYTES / 2).contains(&size) {
        return;
    }
    with_cache(|cache| {
        let Some(partition) = cache.partition.clone() else {
            return;
        };
        if let Some(lazy) = lazy {
            lazy.keep_functions();
        }
        cache.keep(Entry {
            partition,
            source: source.clone(),
            name: name.into(),
            compiled,
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::code::debug::DebugInfoMode;
    use crate::engine::compiler::{cached_module, cached_script};

    fn text(size: usize) -> Vec<u8> {
        let mut text = b"function f() { return 1 } f(); //".to_vec();
        text.resize(size, b' ');
        text
    }

    fn compile(source: &[u8], name: &str) -> Arc<UnlinkedFunction> {
        cached_script(source, name, DebugInfoMode::Full, true).unwrap()
    }

    #[test]
    fn a_partition_shares_with_itself_alone() {
        let source = text(600);
        let (first, second) = (compile(&source, "a.js"), compile(&source, "a.js"));
        assert!(
            !Arc::ptr_eq(&first, &second),
            "off until a partition is set"
        );
        set_partition(Some("https://a.example"));
        let first = compile(&source, "a.js");
        assert!(Arc::ptr_eq(&first, &compile(&source, "a.js")));
        let here = Kept::here();
        let has = |name| std::thread::scope(|s| s.spawn(|| here.has(&source, name, false)).join());
        assert!(has("a.js").unwrap() && !has("b.js").unwrap());
        assert!(!here.has(&source, "a.js", true));
        assert!(!Arc::ptr_eq(&first, &compile(&source, "b.js")));
        assert!(!Arc::ptr_eq(&first, &compile(&text(601), "a.js")));
        set_partition(Some("https://a.example"));
        assert!(Arc::ptr_eq(&first, &compile(&source, "a.js")));
        let module = |name| cached_module(&source, name, DebugInfoMode::Full, true).unwrap();
        assert!(Arc::ptr_eq(&module("a.js"), &module("a.js")));
        assert!(!Arc::ptr_eq(&module("a.js"), &module("b.js")));
        set_partition(Some("https://b.example"));
        let other = compile(&source, "a.js");
        assert!(!Arc::ptr_eq(&first, &other));
        assert!(Kept::here().has(&source, "a.js", false));
        set_partition(Some("https://a.example"));
        assert!(Arc::ptr_eq(&first, &compile(&source, "a.js")));
        set_partition(Some("https://b.example"));
        assert!(Arc::ptr_eq(&other, &compile(&source, "a.js")));
        set_partition(None);
        assert!(!Arc::ptr_eq(&first, &compile(&source, "a.js")));
        assert!(!Kept::here().has(&source, "a.js", false));
        assert_eq!(with_cache(|cache| cache.entries.len()), 6);
    }

    #[test]
    fn what_is_kept_is_bounded_and_the_last_used_stays() {
        set_partition(Some("https://a.example"));
        let often = compile(&text(700), "often.js");
        for index in 0..20 {
            compile(&text((1 << 20) + index), "large.js");
            assert!(Arc::ptr_eq(&often, &compile(&text(700), "often.js")));
        }
        with_cache(|cache| {
            assert!(cache.bytes <= KEPT_BYTES);
            let sizes = cache.entries.iter().map(|e| e.source.raw_bytes().len());
            assert_eq!(cache.bytes, sizes.sum::<usize>());
        });
        compile(&text(100), "short.js");
        assert!(script(&text(100), "short.js").is_none());
        set_partition(None);
    }
}
