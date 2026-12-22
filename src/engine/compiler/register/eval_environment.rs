//! The bytes that describe one direct `eval` call's scope: what the front
//! end needs to compile the source there. The core stores them beside the
//! call's cells and hands them back with the source.

use super::{JsString, LowerError};
use crate::engine::code::function::metadata::{
    ClosureVariableKind as Kind, EvalCallerProfile, EvalCallerVariableTarget, EvalEnvironment,
    EvalRootBinding, EvalScopeKind as Scope, EvalVariableEnvironment,
};
use crate::engine::compiler::EvalCompileContext;

/// Every binding kind, in the order of its encoding.
const KINDS: [Kind; 12] = [
    Kind::Normal,
    Kind::ModuleImportView,
    Kind::FunctionName,
    Kind::GlobalFunction,
    Kind::EvalVariableObject,
    Kind::ArgEvalVariableObject,
    Kind::WithObject,
    Kind::PrivateField,
    Kind::PrivateMethod,
    Kind::PrivateGetter,
    Kind::PrivateSetter,
    Kind::PrivateGetterSetter,
];

/// Every scope kind, in the order of its encoding.
const SCOPES: [Scope; 10] = [
    Scope::FunctionRoot,
    Scope::Parameter,
    Scope::FunctionBody,
    Scope::ProgramBody,
    Scope::Block,
    Scope::If,
    Scope::For,
    Scope::Switch,
    Scope::Catch,
    Scope::With,
];

const STRICT: u8 = 1 << 0;
const SUPER_CALL: u8 = 1 << 1;
const SUPER: u8 = 1 << 2;
const ARGUMENTS_FORBIDDEN: u8 = 1 << 3;

const LEXICAL: u8 = 1 << 0;
const CONST: u8 = 1 << 1;
const CATCH_PARAMETER: u8 = 1 << 2;

/// The variable target of sloppy code whose variables are global.
const GLOBAL_TARGET: u32 = u32::MAX;

fn position<T: PartialEq>(all: &[T], item: &T) -> u8 {
    all.iter()
        .position(|candidate| candidate == item)
        .expect("a listed kind") as u8
}

fn u32_of(value: usize) -> Result<[u8; 4], LowerError> {
    u32::try_from(value)
        .map(u32::to_le_bytes)
        .map_err(|_| LowerError::Internal("an eval environment past 32 bits".into()))
}

/// Encodes `environment`. Its bindings keep their order, which is the order
/// of the cells beside it.
pub(super) fn encode(
    environment: &EvalEnvironment<JsString>,
    arguments_forbidden: bool,
) -> Result<Box<[u8]>, LowerError> {
    let mut target = GLOBAL_TARGET;
    if let EvalVariableEnvironment::VariableObject { scope, source } =
        environment.variable_environment
    {
        let index = environment
            .scopes
            .iter()
            .enumerate()
            .flat_map(|(index, scope)| scope.bindings.iter().map(move |b| (index, b.source)))
            .position(|(index, candidate)| index == usize::from(scope) && candidate == source)
            .ok_or_else(|| LowerError::Internal("eval variables without their object".into()))?;
        target = u32::from_le_bytes(u32_of(index)?);
    }
    let flags = [
        (environment.caller_strict, STRICT),
        (environment.super_call_allowed, SUPER_CALL),
        (environment.super_allowed, SUPER),
        (arguments_forbidden, ARGUMENTS_FORBIDDEN),
    ];
    let mut out = vec![flag_byte(&flags)];
    out.extend(target.to_le_bytes());
    out.extend(u32_of(environment.scopes.len())?);
    for scope in &environment.scopes {
        out.push(position(&SCOPES, &scope.kind));
        out.extend(u32_of(scope.bindings.len())?);
        for binding in &scope.bindings {
            out.push(position(&KINDS, &binding.kind));
            out.push(flag_byte(&[
                (binding.is_lexical, LEXICAL),
                (binding.is_const, CONST),
                (binding.is_catch_parameter, CATCH_PARAMETER),
            ]));
            let units = binding.name.utf16_units();
            out.extend(u32_of(units.len())?);
            out.extend(units.flat_map(u16::to_le_bytes));
        }
    }
    Ok(out.into())
}

fn flag_byte(flags: &[(bool, u8)]) -> u8 {
    flags
        .iter()
        .filter(|(set, _)| *set)
        .fold(0, |byte, (_, flag)| byte | flag)
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let (head, tail) = self.0.split_at_checked(count)?;
        self.0 = tail;
        Some(head)
    }

    fn u8(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }

    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }
}

/// The compile context of eval code in the scope [`encode`] described, or
/// `None` for bytes it did not write (a damaged code image).
pub(crate) fn decode(bytes: &[u8]) -> Option<EvalCompileContext> {
    let mut reader = Reader(bytes);
    let flags = reader.u8()?;
    let target = reader.u32()?;
    let mut scope_kinds = Vec::new();
    let mut bindings = Vec::new();
    for scope in 0..reader.u32()? {
        let scope = u16::try_from(scope).ok()?;
        scope_kinds.push(*SCOPES.get(usize::from(reader.u8()?))?);
        for _ in 0..reader.u32()? {
            let kind = *KINDS.get(usize::from(reader.u8()?))?;
            let binding = reader.u8()?;
            let length = reader.u32()? as usize;
            let units = reader.take(length.checked_mul(2)?)?;
            let units = units
                .as_chunks()
                .0
                .iter()
                .map(|unit| u16::from_le_bytes(*unit));
            bindings.push(EvalRootBinding {
                name: JsString::try_from_utf16(units).ok()?,
                scope,
                is_lexical: binding & LEXICAL != 0,
                is_const: binding & CONST != 0,
                kind,
                is_catch_parameter: binding & CATCH_PARAMETER != 0,
            });
        }
    }
    let strict = flags & STRICT != 0;
    let variable_target = if strict {
        EvalCallerVariableTarget::StrictLocal
    } else if target == GLOBAL_TARGET {
        EvalCallerVariableTarget::Global
    } else {
        EvalCallerVariableTarget::ExternalBinding(u16::try_from(target).ok()?)
    };
    let mut context = EvalCompileContext::direct_with_profile(
        strict,
        bindings,
        EvalCallerProfile {
            scope_kinds: scope_kinds.into(),
            variable_target,
        },
        flags & SUPER_CALL != 0,
        flags & SUPER != 0,
    );
    context.arguments_forbidden = flags & ARGUMENTS_FORBIDDEN != 0;
    Some(context)
}
