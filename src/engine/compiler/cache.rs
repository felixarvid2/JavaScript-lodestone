//! The compiled scripts and modules of one site.
//!
//! Its pages mostly run the same scripts. The front end's result does not
//! depend on the runtime, so a second page, a reload or a frame lowers what
//! the first one parsed. The functions compiled at their first call are kept
//! with the script they are in.
//!
//! How long a script takes to compile tells whether it was here, so the cache
//! holds what one partition compiled and is emptied when the partition
//! changes. It is off until the embedder names one.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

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
    Script(Rc<UnlinkedFunction>),
    Module(Rc<UnlinkedModule>),
}

struct Entry {
    source: SourceText,
    name: Box<str>,
    compiled: Compiled,
}

#[derive(Default)]
struct Cache {
    partition: Option<Box<str>>,
    /// The one used last is at the back.
    entries: VecDeque<Entry>,
    bytes: usize,
}

thread_local! {
    static CACHE: RefCell<Cache> = RefCell::default();
}

/// Keeps what is compiled from now on for `partition`, and nothing that
/// another one compiled. `None` turns the cache off.
pub(crate) fn set_partition(partition: Option<&str>) {
    CACHE.with_borrow_mut(|cache| {
        if cache.partition.as_deref() != partition {
            *cache = Cache {
                partition: partition.map(Box::from),
                ..Cache::default()
            };
        }
    });
}

impl Cache {
    fn find(&mut self, source: &[u8], wanted: impl Fn(&Entry) -> bool) -> Option<&Entry> {
        let same = |entry: &Entry| wanted(entry) && entry.source.raw_bytes() == source;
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

pub(super) fn script(source: &[u8], name: &str) -> Option<Rc<UnlinkedFunction>> {
    CACHE.with_borrow_mut(|cache| {
        let script = |entry: &Entry| matches!(entry.compiled, Compiled::Script(_));
        let entry = cache.find(source, |entry| script(entry) && *entry.name == *name)?;
        match &entry.compiled {
            Compiled::Script(script) => Some(Rc::clone(script)),
            Compiled::Module(_) => None,
        }
    })
}

/// The module `source`, under any name when `name` does not matter.
pub(super) fn module(source: &[u8], name: Option<&str>) -> Option<Rc<UnlinkedModule>> {
    CACHE.with_borrow_mut(|cache| {
        let module = |entry: &Entry| matches!(entry.compiled, Compiled::Module(_));
        let named = |entry: &Entry| name.is_none_or(|name| *entry.name == *name);
        let entry = cache.find(source, |entry| module(entry) && named(entry))?;
        match &entry.compiled {
            Compiled::Module(module) => Some(Rc::clone(module)),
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
    lazy: Option<&Rc<LazySource>>,
) {
    let size = source.raw_bytes().len();
    if !(SHORTEST..=KEPT_BYTES / 2).contains(&size) {
        return;
    }
    CACHE.with_borrow_mut(|cache| {
        if cache.partition.is_none() {
            return;
        }
        if let Some(lazy) = lazy {
            lazy.keep_functions();
        }
        cache.keep(Entry {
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

    fn compile(source: &[u8], name: &str) -> Rc<UnlinkedFunction> {
        cached_script(source, name, DebugInfoMode::Full, true).unwrap()
    }

    #[test]
    fn one_partition_shares_and_another_starts_empty() {
        let source = text(600);
        let (first, second) = (compile(&source, "a.js"), compile(&source, "a.js"));
        assert!(!Rc::ptr_eq(&first, &second), "off until a partition is set");
        set_partition(Some("https://a.example"));
        let first = compile(&source, "a.js");
        assert!(Rc::ptr_eq(&first, &compile(&source, "a.js")));
        assert!(!Rc::ptr_eq(&first, &compile(&source, "b.js")));
        assert!(!Rc::ptr_eq(&first, &compile(&text(601), "a.js")));
        set_partition(Some("https://a.example"));
        assert!(Rc::ptr_eq(&first, &compile(&source, "a.js")));
        let module = |name| cached_module(&source, name, DebugInfoMode::Full, true).unwrap();
        assert!(Rc::ptr_eq(&module("a.js"), &module("a.js")));
        assert!(!Rc::ptr_eq(&module("a.js"), &module("b.js")));
        set_partition(Some("https://b.example"));
        assert!(!Rc::ptr_eq(&first, &compile(&source, "a.js")));
        set_partition(None);
        assert!(CACHE.with_borrow(|cache| cache.entries.is_empty()));
    }

    #[test]
    fn what_is_kept_is_bounded_and_the_last_used_stays() {
        set_partition(Some("https://a.example"));
        let often = compile(&text(700), "often.js");
        for index in 0..20 {
            compile(&text((1 << 20) + index), "large.js");
            assert!(Rc::ptr_eq(&often, &compile(&text(700), "often.js")));
        }
        CACHE.with_borrow(|cache| {
            assert!(cache.bytes <= KEPT_BYTES);
            let sizes = cache.entries.iter().map(|e| e.source.raw_bytes().len());
            assert_eq!(cache.bytes, sizes.sum::<usize>());
        });
        compile(&text(100), "short.js");
        assert!(script(&text(100), "short.js").is_none());
        set_partition(None);
    }
}
