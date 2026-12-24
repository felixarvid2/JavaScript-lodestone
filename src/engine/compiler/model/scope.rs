//! Lexical scope identities and declaration-order indexes shared by compilation stages.

use super::bindings::BindingId;
use crate::engine::compiler::model::bindings::IrBinding;
use crate::engine::compiler::names::NameId;
use oxide_core::FxHashMap;

/// Function-local lexical scope identity. QuickJS carries the corresponding
/// `scope_level` beside every unresolved scope opcode; keeping it typed avoids
/// accidentally resolving a child use from the parent's final parse scope.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(in crate::engine::compiler) struct ScopeId(pub(in crate::engine::compiler) u32);

impl ScopeId {
    /// The scope at `index` of its function's table. Every scope opens at a
    /// distinct source token, so an index fits a 32-bit source offset.
    pub(in crate::engine::compiler) const fn new(index: usize) -> Self {
        Self(index as u32)
    }

    /// The scope's index in its function's table.
    pub(in crate::engine::compiler) const fn index(self) -> usize {
        self.0 as usize
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::engine::compiler) enum ScopeKind {
    FunctionRoot,
    /// Declarative environment used while evaluating non-simple formal
    /// parameters. It is deliberately parentless: parameter initializers may
    /// see parameter cells and selected function pseudo-bindings, but never
    /// declarations from the authored body variable environment.
    Parameter,
    FunctionBody,
    ProgramBody,
    Block,
    /// QuickJS's class-body scope. It owns private-name declarations plus the
    /// compiler-only lexical cells used to retain computed field keys. It is
    /// separate from the class-name scope so heritage evaluation cannot observe
    /// names declared later in the body.
    ClassPrivate,
    If,
    For,
    Switch,
    Catch,
    With,
}

#[derive(Debug)]
pub(in crate::engine::compiler) struct IrScope {
    pub(in crate::engine::compiler) parent: Option<ScopeId>,
    pub(in crate::engine::compiler) kind: ScopeKind,
    /// This nested lexical scope is entered and left while formal-parameter
    /// initialization is still running.  It is distinct from the Parameter
    /// scope itself: its bindings may be captured by closures created in an
    /// initializer, but must never be mistaken for authored body lexicals.
    pub(in crate::engine::compiler) is_parameter_initializer: bool,
    pub(in crate::engine::compiler) bindings: Vec<BindingId>,
    /// Last binding in declaration order for each name. The ordered list remains
    /// authoritative for validation, lowering and observable declaration order.
    /// Boxing keeps every small scope's header compact; only large scopes allocate it.
    pub(in crate::engine::compiler) bindings_by_name: Option<Box<FxHashMap<NameId, NamedBinding>>>,
}

/// The bindings of one name in a scope.
#[derive(Clone, Copy, Debug)]
pub(in crate::engine::compiler) struct NamedBinding {
    last: BindingId,
    /// There are others before the last.
    repeated: bool,
}

impl IrScope {
    pub(in crate::engine::compiler) fn binding_named(
        &self,
        name: NameId,
        bindings: &[IrBinding],
    ) -> Option<BindingId> {
        if let Some(index) = &self.bindings_by_name {
            return index.get(&name).map(|named| named.last);
        }
        self.bindings.iter().rev().copied().find(|id| {
            bindings
                .get(id.0)
                .is_some_and(|binding| binding.name == name)
        })
    }

    /// The last binding of `name` that `fits`.
    pub(in crate::engine::compiler) fn binding_named_where(
        &self,
        name: NameId,
        bindings: &[IrBinding],
        fits: impl Fn(&IrBinding) -> bool,
    ) -> Option<BindingId> {
        if let Some(index) = &self.bindings_by_name {
            let named = index.get(&name)?;
            if bindings.get(named.last.0).is_some_and(&fits) {
                return Some(named.last);
            }
            if !named.repeated {
                return None;
            }
        }
        self.bindings.iter().rev().copied().find(|id| {
            bindings
                .get(id.0)
                .is_some_and(|binding| binding.name == name && fits(binding))
        })
    }

    pub(in crate::engine::compiler) fn index_binding(
        &mut self,
        name: NameId,
        binding: BindingId,
        bindings: &[IrBinding],
    ) {
        if let Some(index) = &mut self.bindings_by_name {
            add_named(index, name, binding);
        } else if self.bindings.len() > 8 {
            self.rebuild_name_index(bindings);
        }
    }

    pub(in crate::engine::compiler) fn rebuild_name_index(&mut self, bindings: &[IrBinding]) {
        if self.bindings.len() <= 8 {
            self.bindings_by_name = None;
            return;
        }
        let index = self.bindings_by_name.get_or_insert_with(Box::default);
        index.clear();
        for &binding in &self.bindings {
            add_named(index, bindings[binding.0].name, binding);
        }
    }
}

fn add_named(index: &mut FxHashMap<NameId, NamedBinding>, name: NameId, last: BindingId) {
    index
        .entry(name)
        .and_modify(|named| {
            *named = NamedBinding {
                last,
                repeated: true,
            }
        })
        .or_insert(NamedBinding {
            last,
            repeated: false,
        });
}
