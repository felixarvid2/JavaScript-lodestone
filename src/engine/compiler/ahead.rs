//! Modules parsed ahead of their compilation.
//!
//! A host reads a module's requests to load what it imports, and compiles
//! the module when all of its graph is there. The tree the requests were read
//! from is kept until then, so that a module is parsed once.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use super::model::ir::function::FunctionTree;
use super::parser::context::RootCompileContext;
use super::{cache, resolved_tree, validate_source_length};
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
        RefCell::new(Parsed { trees: VecDeque::new(), bytes: 0 })
    };
}

struct Parsed {
    trees: VecDeque<FunctionTree<'static>>,
    bytes: usize,
}

impl Parsed {
    fn keep(&mut self, tree: FunctionTree<'static>) {
        self.bytes += tree.source.raw_bytes().len();
        self.trees.push_back(tree);
        while self.bytes > KEPT_BYTES
            && let Some(oldest) = self.trees.pop_front()
        {
            self.bytes -= oldest.source.raw_bytes().len();
        }
    }

    fn take(&mut self, source: &[u8]) -> Option<FunctionTree<'static>> {
        let same = |tree: &FunctionTree| tree.source.raw_bytes() == source;
        let index = self.trees.iter().position(same)?;
        let tree = self.trees.remove(index)?;
        self.bytes -= source.len();
        Some(tree)
    }
}

/// What the module `source` imports, in order.
pub(crate) fn module_requests(source: &[u8]) -> Result<Vec<ModuleRequest>, Error> {
    if let Some(module) = cache::module(source, None) {
        return Ok(module.requested_modules().to_vec());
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
    PARSED.with_borrow_mut(|parsed| parsed.keep(tree));
    Ok(requests)
}

/// The tree of the module `source`, to be compiled as `name`, if it was
/// parsed ahead.
pub(super) fn take(source: &[u8], name: &JsString) -> Option<FunctionTree<'static>> {
    let mut tree = PARSED.with_borrow_mut(|parsed| parsed.take(source))?;
    if let Some(shared) = &mut tree.lazy {
        Rc::get_mut(shared)?.rename(name.clone());
    }
    tree.filename = name.clone();
    Some(tree)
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
            assert!(PARSED.with_borrow(|parsed| parsed.trees.is_empty() && parsed.bytes == 0));
            format!("{:?}", module.unwrap())
        };
        assert_eq!(compiled(true), compiled(false));
    }

    #[test]
    fn what_is_kept_is_bounded() {
        let mut parsed = Parsed {
            trees: VecDeque::new(),
            bytes: 0,
        };
        for index in 0..20 {
            let text = format!("export let a{index};{}", " ".repeat(1 << 20));
            let text = SourceText::try_from_raw_bytes(text.as_bytes()).unwrap();
            let (name, context) = (JsString::from_static("m"), RootCompileContext::Module);
            let tree = resolved_tree(&text, name, DebugInfoMode::Full, context, true).unwrap();
            parsed.keep(tree.into_owned());
            assert!(parsed.bytes <= KEPT_BYTES);
        }
        assert_eq!(parsed.trees.len(), 7);
        assert!(parsed.take(b"export let b;").is_none());
    }
}
