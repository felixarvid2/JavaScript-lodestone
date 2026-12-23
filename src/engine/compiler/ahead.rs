//! Scripts and modules parsed ahead of their compilation.
//!
//! A host reads a module's requests to load what it imports, and compiles
//! the module when all of its graph is there. The tree the requests were read
//! from is kept until then, so that a module is parsed once.
//!
//! The front end needs no runtime, so a host can also run it on the thread
//! that fetched the text ([`Prepared`]), while the page's thread does
//! something else.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::Arc;

use super::cache::Compiled;
use super::lazy::LazySource;
use super::model::ir::function::FunctionTree;
use super::parser::context::RootCompileContext;
use super::{
    cache, finish_unlinked_module_tree, lower_unlinked_tree, resolved_tree, validate_source_length,
};
use crate::engine::api::error::Error;
use crate::engine::code::debug::DebugInfoMode;
use crate::engine::code::module::ModuleRequest;
use crate::engine::value::JsString;
use crate::source::text::SourceText;

/// The bytes of source whose trees are kept. A graph that is never evaluated
/// leaves its trees behind, until later ones take their place.
const KEPT_BYTES: usize = 8 << 20;

thread_local! {
    static PARSED: RefCell<Parsed> = const {
        RefCell::new(Parsed { entries: VecDeque::new(), bytes: 0, counts: (0, 0) })
    };
}

struct Parsed {
    /// With the partition of the [`cache`] they were kept in.
    entries: VecDeque<(Option<Arc<str>>, Entry)>,
    bytes: usize,
    /// The prepared ones kept and taken so far.
    counts: (u64, u64),
}

enum Entry {
    Tree(Box<FunctionTree<'static>>),
    Prepared(Prepared),
}

impl Entry {
    fn source(&self) -> &[u8] {
        match self {
            Entry::Tree(tree) => tree.source.raw_bytes(),
            Entry::Prepared(prepared) => prepared.source.raw_bytes(),
        }
    }
}

/// What the front end makes of a script or a module. Any thread can make it,
/// and the thread that is to run it keeps it until then.
pub(crate) struct Prepared {
    pub(super) source: SourceText,
    name: Box<str>,
    pub(super) compiled: Compiled,
    pub(super) lazy: Option<Arc<LazySource>>,
}

const _: () = {
    const fn sent<T: Send>() {}
    sent::<Prepared>();
};

impl Prepared {
    pub(crate) fn new(source: &[u8], name: &str, module: bool) -> Result<Self, Error> {
        validate_source_length(source.len())?;
        let source = SourceText::try_from_raw_bytes(source)?;
        let filename = JsString::try_from_utf8(name)?;
        let debug_info = DebugInfoMode::Full;
        let context = if module {
            RootCompileContext::Module
        } else {
            RootCompileContext::Script
        };
        let tree = resolved_tree(&source, filename, debug_info, context, true)?;
        let lazy = tree.lazy.clone();
        let compiled = if module {
            Compiled::Module(Arc::new(finish_unlinked_module_tree(tree, debug_info)?))
        } else {
            Compiled::Script(Arc::new(lower_unlinked_tree(tree, debug_info)?))
        };
        Ok(Self {
            source,
            name: name.into(),
            compiled,
            lazy,
        })
    }

    /// Keeps it for this thread's next compilation of the text by this name.
    pub(crate) fn keep(self) {
        PARSED.with_borrow_mut(|parsed| {
            parsed.counts.0 += 1;
            parsed.keep(Entry::Prepared(self));
        });
    }
}

/// Whether this thread can compile the script or module `source` without
/// parsing it, because another thread did or because it is in the [`cache`].
pub(crate) fn is_parsed(source: &[u8], module: bool) -> bool {
    let cached = match module {
        true => cache::module(source, None).is_some(),
        false => cache::script(source, None).is_some(),
    };
    cached || PARSED.with_borrow(|parsed| parsed.has(source, module))
}

/// How many prepared scripts and modules this thread was given, and how many
/// of them it has compiled.
pub(crate) fn counts() -> (u64, u64) {
    PARSED.with_borrow(|parsed| parsed.counts)
}

impl Parsed {
    fn keep(&mut self, entry: Entry) {
        self.bytes += entry.source().len();
        self.entries.push_back((cache::partition(), entry));
        while self.bytes > KEPT_BYTES
            && let Some((_, oldest)) = self.entries.pop_front()
        {
            self.bytes -= oldest.source().len();
        }
    }

    fn take(&mut self, source: &[u8], wanted: impl Fn(&Entry) -> bool) -> Option<Entry> {
        let partition = cache::partition();
        let index = self.entries.iter().position(|(of, entry)| {
            wanted(entry) && *of == partition && entry.source() == source
        })?;
        let (_, entry) = self.entries.remove(index)?;
        self.bytes -= source.len();
        Some(entry)
    }

    fn has(&self, source: &[u8], module: bool) -> bool {
        let partition = cache::partition();
        self.entries.iter().any(|(of, entry)| {
            matches!(entry, Entry::Prepared(prepared)
                if matches!(prepared.compiled, Compiled::Module(_)) == module)
                && *of == partition
                && entry.source() == source
        })
    }

    /// What the module `source` imports, if it was prepared.
    fn requests(&self, source: &[u8]) -> Option<Vec<ModuleRequest>> {
        let partition = cache::partition();
        let ours = self.entries.iter().filter(|(of, _)| *of == partition);
        ours.map(|(_, entry)| entry).find_map(|entry| match entry {
            Entry::Prepared(Prepared {
                source: text,
                compiled: Compiled::Module(module),
                ..
            }) if text.raw_bytes() == source => Some(module.requested_modules().to_vec()),
            _ => None,
        })
    }
}

/// What the module `source` imports, in order.
pub(crate) fn module_requests(source: &[u8]) -> Result<Vec<ModuleRequest>, Error> {
    if let Some(module) = cache::module(source, None) {
        return Ok(module.requested_modules().to_vec());
    }
    if let Some(requests) = PARSED.with_borrow(|parsed| parsed.requests(source)) {
        return Ok(requests);
    }
    validate_source_length(source.len())?;
    let text = SourceText::try_from_raw_bytes(source)?;
    let name = JsString::from_static("<module>");
    let context = RootCompileContext::Module;
    let tree = resolved_tree(&text, name, DebugInfoMode::Full, context, true)?.into_owned();
    let module = tree.module.as_ref();
    let requests = module
        .ok_or_else(|| Error::internal("module compiler produced no module record"))?
        .requested_modules()
        .to_vec();
    PARSED.with_borrow_mut(|parsed| parsed.keep(Entry::Tree(Box::new(tree))));
    Ok(requests)
}

/// The tree of the module `source`, to be compiled as `name`, if it was
/// parsed ahead.
pub(super) fn take(source: &[u8], name: &JsString) -> Option<FunctionTree<'static>> {
    let tree = |entry: &Entry| matches!(entry, Entry::Tree(_));
    let entry = PARSED.with_borrow_mut(|parsed| parsed.take(source, tree))?;
    let Entry::Tree(mut tree) = entry else {
        return None;
    };
    if let Some(shared) = &mut tree.lazy {
        Arc::get_mut(shared)?.rename(name.clone());
    }
    tree.filename = name.clone();
    Some(*tree)
}

/// The script or module `source` by the name `name`, if it was prepared.
pub(super) fn take_prepared(source: &[u8], name: &str, module: bool) -> Option<Prepared> {
    let wanted = |entry: &Entry| {
        matches!(entry, Entry::Prepared(prepared)
            if *prepared.name == *name
                && matches!(prepared.compiled, Compiled::Module(_)) == module)
    };
    PARSED.with_borrow_mut(|parsed| match parsed.take(source, wanted)? {
        Entry::Prepared(prepared) => {
            parsed.counts.1 += 1;
            Some(prepared)
        }
        Entry::Tree(_) => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOURCE: &str = "import a from './a.js'; export * from './b.js';\n\
        export function late(x) { return () => a + x; }\nexport default class { m() {} }";

    #[test]
    fn a_module_parsed_ahead_compiles_as_one_that_was_not() {
        let name = "https://example.org/main.js";
        let compiled = |ahead: bool| {
            if ahead {
                let requests = module_requests(SOURCE.as_bytes()).unwrap();
                let texts: Vec<_> = requests
                    .iter()
                    .map(|request| request.specifier.to_utf8_lossy())
                    .collect();
                assert_eq!(texts, ["./a.js", "./b.js"]);
            }
            let source = SOURCE.as_bytes();
            let module = super::super::cached_module(source, name, DebugInfoMode::Full, true);
            assert!(PARSED.with_borrow(|parsed| parsed.entries.is_empty() && parsed.bytes == 0));
            format!("{:?}", module.unwrap())
        };
        assert_eq!(compiled(true), compiled(false));
    }

    #[test]
    fn what_another_thread_prepared_compiles_as_what_was_not() {
        let name = "https://example.org/main.js";
        let script = "var a = [1n << 70n, /x+/g]; function late(x) { return () => a + x; }";
        for (source, module) in [(script, false), (SOURCE, true)] {
            let source = source.as_bytes();
            let mode = DebugInfoMode::Full;
            let compiled = || match module {
                true => format!(
                    "{:?}",
                    super::super::cached_module(source, name, mode, true)
                ),
                false => format!(
                    "{:?}",
                    super::super::cached_script(source, name, mode, true)
                ),
            };
            let expected = compiled();
            let prepared = std::thread::scope(|scope| {
                let thread = scope.spawn(|| Prepared::new(source, name, module).unwrap());
                thread.join().unwrap()
            });
            assert!(!is_parsed(source, module));
            prepared.keep();
            assert!(is_parsed(source, module) && !is_parsed(source, !module));
            if module {
                assert_eq!(module_requests(source).unwrap().len(), 2);
            }
            assert!(take_prepared(source, "other.js", module).is_none());
            assert!(take_prepared(source, name, !module).is_none());
            assert_eq!(PARSED.with_borrow(|parsed| parsed.entries.len()), 1);
            assert_eq!(compiled(), expected);
            assert!(!cache::Kept::here().has(source, name, module));
            assert!(PARSED.with_borrow(|parsed| parsed.entries.is_empty() && parsed.bytes == 0));
        }
        assert!(Prepared::new(b"var var", name, false).is_err());
        // More than the stack of a thread takes is an error there, too.
        let deep = "(".repeat(200_000);
        let failed = std::thread::spawn(move || Prepared::new(deep.as_bytes(), "", false).is_err());
        assert!(failed.join().unwrap());
    }

    #[test]
    fn what_is_kept_is_bounded() {
        let mut parsed = Parsed {
            entries: VecDeque::new(),
            bytes: 0,
            counts: (0, 0),
        };
        for index in 0..20 {
            let text = format!("export let a{index};{}", " ".repeat(1 << 20));
            let text = SourceText::try_from_raw_bytes(text.as_bytes()).unwrap();
            let (name, context) = (JsString::from_static("m"), RootCompileContext::Module);
            let tree = resolved_tree(&text, name, DebugInfoMode::Full, context, true).unwrap();
            parsed.keep(Entry::Tree(Box::new(tree.into_owned())));
            assert!(parsed.bytes <= KEPT_BYTES);
        }
        assert_eq!(parsed.entries.len(), 7);
        assert!(parsed.take(b"export let b;", |_| true).is_none());
    }
}
