//! The iterator protocol for natives and the loop's slow paths: `GetIterator`,
//! `IteratorStepValue` and `IteratorClose`.
//!
//! An [`Iter`] over an unmodified `Array` (no own `@@iterator`, and the
//! realm's array iteration still pristine) walks the elements directly and
//! allocates neither the iterator nor any `{value, done}` result; every
//! other iterable goes through its `next` method.

use crate::vm::wording;
use alloc::format;
use alloc::vec::Vec;

use super::error;
use super::object;
use super::ops;
use super::property;
use super::{Cx, Throw};
use crate::heap::object::ObjectKind;
use crate::runtime::{Intrinsic, Names, WellKnown};
use crate::value::{ObjectId, Value};

/// An iterator record. The values it names are rooted on the root stack by
/// [`get_iterator`] until the caller cuts the stack back.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Iter {
    /// The general protocol: the iterator and its `next` method.
    Protocol { iterator: Value, next: Value },
    /// A pristine array walked by index; `length` is read live.
    Array { array: ObjectId, index: u32 },
}

/// Whether `value` iterates as an unmodified array: an `Array` whose
/// `@@iterator` and `%ArrayIteratorPrototype%.next` are the intrinsic ones.
pub(crate) fn is_pristine_array(cx: &mut Cx<'_>, value: Value) -> bool {
    let Some(array) = value.as_object() else {
        return false;
    };
    let values = cx.realm.intrinsic(Intrinsic::ArrayValues);
    if cx.heap.object_kind(array) != ObjectKind::Array
        // Array iterators are not installed.
        || values == cx.realm.intrinsic(Intrinsic::ObjectPrototype)
    {
        return false;
    }
    let iterator = WellKnown::key(cx.realm.symbols.iterator);
    if property::known_data(cx, array, iterator) != Some(Value::object(values)) {
        return false;
    }
    let iterator_prototype = cx.realm.intrinsic(Intrinsic::ArrayIteratorPrototype);
    let next = Names::key(cx.realm.names.next);
    property::known_data(cx, iterator_prototype, next)
        .and_then(Value::as_object)
        .is_some_and(|next| {
            cx.heap.object_kind(next) == ObjectKind::Function
                && cx.heap.function_record(next).native
                    == crate::builtins::Native::ArrayIteratorNext.index()
        })
}

/// The `Set` that iterating `value` walks, when nothing can tell it apart
/// from reading its entries: its `@@iterator` and
/// `%SetIteratorPrototype%.next` are this realm's intrinsic ones.
pub(crate) fn pristine_set(cx: &mut Cx<'_>, value: Value) -> Option<ObjectId> {
    use crate::builtins::Native;
    use crate::heap::object::InternalTag;
    let set = value.as_object()?;
    if cx.heap.object_kind(set) != ObjectKind::Builtin
        || cx.heap.internal_tag(set) != InternalTag::Set
    {
        return None;
    }
    let iterator = WellKnown::key(cx.realm.symbols.iterator);
    let prototype = cx.realm.intrinsic(Intrinsic::SetIteratorPrototype);
    let next = Names::key(cx.realm.names.next);
    let intrinsic = |cx: &Cx<'_>, function: Option<Value>, native: Native| {
        function.and_then(Value::as_object).is_some_and(|function| {
            cx.heap.object_kind(function) == ObjectKind::Function
                && cx.heap.is_current_native(function, native.index())
        })
    };
    let values = property::known_data(cx, set, iterator);
    if !intrinsic(cx, values, Native::SetValues) {
        return None;
    }
    let next = property::known_data(cx, prototype, next);
    intrinsic(cx, next, Native::SetIteratorNext).then_some(set)
}

/// Appends the entries of a set [`pristine_set`] named to `array` from
/// `index`, and returns the index past them; `None` if there is no such
/// index. Both objects are rooted.
pub(crate) fn append_set(
    cx: &mut Cx<'_>,
    set: ObjectId,
    array: ObjectId,
    index: u32,
) -> Result<Option<u32>, Throw> {
    let length = cx.heap.table(set).len();
    let Some(end) = u32::try_from(length)
        .ok()
        .and_then(|length| index.checked_add(length))
    else {
        return Ok(None);
    };
    error::tick_n(cx, length)?;
    cx.heap
        .reserve_elements(array, end)
        .map_err(|error| error::heap_error(cx, error))?;
    cx.heap.copy_set_keys(set, array, index);
    if cx.heap.array_length(array) < end {
        cx.heap.set_array_length(array, end);
    }
    Ok(Some(end))
}

/// `GetIterator(value, sync)`.
pub(crate) fn get_iterator(cx: &mut Cx<'_>, value: Value) -> Result<Iter, Throw> {
    if is_pristine_array(cx, value) {
        let array = value.as_object().unwrap();
        cx.heap.roots().push(value);
        return Ok(Iter::Array { array, index: 0 });
    }
    if value.is_undefined() || value.is_null() {
        return Err(error::not_iterable_nullish(cx, value));
    }
    let key = WellKnown::key(cx.realm.symbols.iterator);
    let Some(method) = object::get_method(cx, value, key)? else {
        return Err(error::not_iterable(cx, value));
    };
    cx.heap.roots().push(method);
    from_method(cx, value, method)
}

/// `GetIteratorFromMethod(value, method)`.
pub(crate) fn from_method(cx: &mut Cx<'_>, value: Value, method: Value) -> Result<Iter, Throw> {
    let iterator = super::call(cx, method, value, &[])?;
    if iterator.as_object().is_none() {
        return Err(error::worded(cx, "not an object", |_| {
            "Result of the Symbol.iterator method is not an object".into()
        }));
    }
    cx.heap.roots().push(iterator);
    let next = property::get_known(cx, iterator, Names::key(cx.realm.names.next))?;
    cx.heap.roots().push(next);
    Ok(Iter::Protocol { iterator, next })
}

/// `GetIteratorDirect(obj)`: an iterator record over an object and its
/// `next`, for the iterator helpers.
pub(crate) fn direct(cx: &mut Cx<'_>, iterator: Value) -> Result<Iter, Throw> {
    if iterator.as_object().is_none() {
        return Err(error::type_error(cx, "not an object"));
    }
    cx.heap.roots().push(iterator);
    let next = property::get_known(cx, iterator, Names::key(cx.realm.names.next))?;
    cx.heap.roots().push(next);
    Ok(Iter::Protocol { iterator, next })
}

/// What the `next` of an intrinsic iterator came to, before
/// [`Stepped::into_result`] makes the result object of it.
pub(crate) enum Stepped {
    Value(Value),
    /// Finished, with a generator's return value.
    Done(Value),
    /// The delegate's own result object, from a `yield*`.
    Result(Value),
}

impl Stepped {
    /// The object `next` returns.
    pub(crate) fn into_result(self, cx: &mut Cx<'_>) -> Result<Value, Throw> {
        match self {
            Stepped::Value(value) => result_object(cx, value, false),
            Stepped::Done(value) => result_object(cx, value, true),
            Stepped::Result(result) => Ok(result),
        }
    }
}

/// Steps an iterator whose `next` is the running realm's intrinsic one
/// without the result object, which nothing could observe: `value` and
/// `done` would be its own data properties. `None` for any other iterator.
pub(crate) fn native_step(
    cx: &mut Cx<'_>,
    iterator: Value,
    next: Value,
) -> Option<Result<Stepped, Throw>> {
    use crate::builtins::{self, Native};
    use crate::heap::object::InternalTag;
    let object = iterator.as_object()?;
    let next = next.as_object()?;
    let tag = cx.heap.internal_tag(object);
    let native = match tag {
        InternalTag::Generator => Native::GeneratorNext,
        InternalTag::ArrayIterator => Native::ArrayIteratorNext,
        InternalTag::StringIterator => Native::StringIteratorNext,
        InternalTag::MapIterator => Native::MapIteratorNext,
        InternalTag::SetIterator => Native::SetIteratorNext,
        InternalTag::IteratorHelper => Native::IteratorHelperNext,
        InternalTag::RegExpStringIterator => Native::RegExpStringIteratorNext,
        _ => return None,
    };
    if cx.heap.object_kind(next) != ObjectKind::Function
        || !cx.heap.is_current_native(next, native.index())
    {
        return None;
    }
    let mark = cx.heap.roots().mark();
    let stepped = match tag {
        InternalTag::Generator => builtins::step_generator(cx, object),
        InternalTag::ArrayIterator => builtins::step_array(cx, object),
        InternalTag::StringIterator => builtins::step_string(cx, object),
        InternalTag::RegExpStringIterator => builtins::step_regexp_string(cx, object),
        // A helper steps the iterator under it from here: a long chain is
        // counted against the native-stack budget, as its calls were.
        InternalTag::IteratorHelper => {
            if cx.heap.vm.enter_native() {
                let stepped = builtins::step_helper(cx, object);
                cx.heap.vm.leave_native();
                stepped
            } else {
                Err(error::stack_overflow(cx))
            }
        }
        _ => builtins::step_collection(cx, object, tag),
    };
    cx.heap.roots().truncate(mark);
    Some(stepped)
}

/// `IteratorStepValue`: the next value, or `None` when done. The value is
/// unrooted.
pub(crate) fn step(cx: &mut Cx<'_>, iter: &mut Iter) -> Result<Option<Value>, Throw> {
    // Every native that drains an iterator steps through here, and a native
    // `next` runs no back-edge or call that would poll.
    error::tick(cx)?;
    match iter {
        Iter::Array { array, index } => {
            let length = cx.heap.array_length(*array);
            if *index >= length {
                return Ok(None);
            }
            let value = cx.heap.get_element(*array, *index);
            let value = if value.is_empty() {
                let key = object::index_key(cx, *index)?;
                object::get_property(cx, *array, key)?
            } else {
                value
            };
            *index += 1;
            Ok(Some(value))
        }
        Iter::Protocol { iterator, next } => {
            let result = match native_step(cx, *iterator, *next) {
                Some(stepped) => match stepped? {
                    Stepped::Value(value) => return Ok(Some(value)),
                    Stepped::Done(_) => return Ok(None),
                    Stepped::Result(result) => result,
                },
                None => super::call_next(cx, *next, *iterator)?,
            };
            let Some(result) = result.as_object() else {
                return Err(error::bad_iterator_result(
                    cx,
                    "iterator must return an object",
                    result,
                ));
            };
            let mark = cx.heap.roots().mark();
            cx.heap.roots().push(Value::object(result));
            let names = cx.realm.names;
            let outcome = (|| {
                let done = object::get_property(cx, result, Names::key(names.done))?;
                if ops::to_boolean(cx.heap, done) {
                    return Ok(None);
                }
                object::get_property(cx, result, Names::key(names.value)).map(Some)
            })();
            cx.heap.roots().truncate(mark);
            outcome
        }
    }
}

/// `IteratorClose(iter, completion)` for a completion that is a throw or a
/// normal early exit: calls `return` if present. A throw completion wins
/// over anything `return` does; a normal one reports `return`'s errors.
pub(crate) fn close(
    cx: &mut Cx<'_>,
    iter: &Iter,
    completion: Result<(), Throw>,
) -> Result<(), Throw> {
    // An interrupt runs no `return`.
    if completion.is_err() && !super::error::catchable(cx) {
        return completion;
    }
    let key = Names::key(cx.realm.names.return_);
    let array = match *iter {
        Iter::Array { array, index } => {
            // Array iterators have no `return` unless a script gave them one.
            let prototype = cx.realm.intrinsic(Intrinsic::ArrayIteratorPrototype);
            if !may_have(cx, prototype, key) {
                return completion;
            }
            Some((array, index))
        }
        Iter::Protocol { .. } => None,
    };
    let mark = cx.heap.roots().mark();
    if let Err(Throw(thrown)) = completion {
        cx.heap.roots().push(thrown);
    }
    let result = (|| {
        let iterator = match (iter, array) {
            (Iter::Protocol { iterator, .. }, _) => *iterator,
            (_, Some((array, index))) => {
                let iterator = crate::builtins::array_iterator_at(cx, array, index)?;
                cx.heap.roots().push(iterator);
                iterator
            }
            (Iter::Array { .. }, None) => unreachable!(),
        };
        let method = match object::get_method(cx, iterator, key) {
            Ok(method) => method,
            Err(throw) => return Err(throw),
        };
        let Some(method) = method else {
            return Ok(None);
        };
        super::call(cx, method, iterator, &[]).map(Some)
    })();
    cx.heap.roots().truncate(mark);
    completion?;
    match result? {
        Some(value) if value.as_object().is_none() => {
            Err(error::bad_iterator_result(cx, "not an object", value))
        }
        _ => Ok(()),
    }
}

/// Whether `object` or a prototype of it has `key`, or is an object whose own rules decide.
fn may_have(cx: &Cx<'_>, object: ObjectId, key: crate::heap::atom::PropertyKey) -> bool {
    let mut next = Some(object);
    while let Some(object) = next {
        if cx.heap.object_kind(object) == ObjectKind::Proxy
            || cx.heap.lookup_own(object, key).is_some()
        {
            return true;
        }
        next = cx.heap.prototype_of(object);
    }
    false
}

/// IteratorToList(GetIterator(value)): every value of an iterable, rooted.
/// A throw while stepping does not close the iterator (7.4.x).
pub(crate) fn collect(cx: &mut Cx<'_>, value: Value) -> Result<Vec<Value>, Throw> {
    let mut iter = get_iterator(cx, value)?;
    let mut values = Vec::new();
    while let Some(value) = step(cx, &mut iter)? {
        cx.heap.roots().push(value);
        values.push(value);
    }
    Ok(values)
}

/// `CreateIterResultObject(value, done)`.
pub(crate) fn result_object(cx: &mut Cx<'_>, value: Value, done: bool) -> Result<Value, Throw> {
    let prototype = cx.realm.intrinsic(Intrinsic::ObjectPrototype);
    let mark = cx.heap.roots().mark();
    cx.heap.roots().push(value);
    let names = cx.realm.names;
    let result = (|| {
        let object = cx
            .heap
            .alloc_object(ObjectKind::Ordinary, Some(prototype), 2)?;
        cx.heap.add_property(
            object,
            Names::key(names.value),
            crate::shape::PropertyFlags::DEFAULT,
            value,
        )?;
        cx.heap.add_property(
            object,
            Names::key(names.done),
            crate::shape::PropertyFlags::DEFAULT,
            Value::bool(done),
        )?;
        Ok(Value::object(object))
    })();
    cx.heap.roots().truncate(mark);
    result.map_err(|error| object::heap_error(cx, error))
}

/// What the running instruction iterates has no iterator.
#[cold]
#[inline(never)]
pub(crate) fn not_iterable(cx: &mut Cx<'_>, value: Value) -> Throw {
    let pc = super::site_of(cx.site_pc) as usize;
    let name = (wording::browser(cx))
        .then(|| wording::iterated(cx, pc))
        .flatten();
    match name {
        Some(name) => error::worded(cx, "value is not iterable", |_| {
            format!("{name} is not iterable")
        }),
        None => error::not_iterable(cx, value),
    }
}

// ---- the loop's iteration opcodes ----

use super::Frame;
use crate::bytecode::{Insn, Opcode};

/// Runs one iteration opcode with the root stack cut back afterwards. A record
/// occupies three registers: the iterator, its `next` and a done flag; or, for
/// a pristine array, the array, `Value::EMPTY` and the next index.
#[inline(never)]
pub(super) fn iter_op(cx: &mut Cx<'_>, frame: &Frame, insn: Insn) -> Result<(), Throw> {
    let mark = cx.heap.roots().mark();
    let result = iter_op_rooted(cx, frame, insn);
    cx.heap.roots().truncate(mark);
    result
}

fn iter_op_rooted(cx: &mut Cx<'_>, frame: &Frame, insn: Insn) -> Result<(), Throw> {
    let base = frame.base as usize;
    let at = |register: u8| base + register as usize;
    match insn.op {
        Opcode::IterStart => {
            let iterable = cx.heap.vm.registers[at(insn.b)];
            let generic = insn.imm != 0;
            let pristine = !generic && is_pristine_array(cx, iterable);
            cx.heap.ics_mut().count_iteration(pristine);
            let record = if pristine {
                [iterable, Value::EMPTY, Value::int32(0)]
            } else {
                let key = WellKnown::key(cx.realm.symbols.iterator);
                let method = if wording::browser(cx) {
                    // The message names what the script iterates.
                    match iterable.is_null() || iterable.is_undefined() {
                        true => None,
                        false => Some(property::get_known(cx, iterable, key)?)
                            .filter(|&method| ops::is_callable(cx.heap, method)),
                    }
                } else {
                    object::get_method(cx, iterable, key)?
                };
                let Some(method) = method else {
                    return Err(not_iterable(cx, iterable));
                };
                cx.heap.roots().push(method);
                match from_method(cx, iterable, method)? {
                    Iter::Protocol { iterator, next } => [iterator, next, Value::FALSE],
                    Iter::Array { .. } => unreachable!(),
                }
            };
            let first = at(insn.a);
            cx.heap.vm.registers[first..first + 3].copy_from_slice(&record);
        }
        Opcode::IterNext => {
            let record = at(insn.b);
            let (value, done) = record_next(cx, record)?;
            cx.heap.vm.registers[at(insn.a)] = value;
            cx.heap.vm.registers[at(insn.c)] = Value::bool(done);
        }
        Opcode::IterSkip => record_skip(cx, at(insn.a))?,
        Opcode::IterClose | Opcode::IterCloseThrow => {
            let record = at(insn.a);
            let registers = &cx.heap.vm.registers;
            let (iterator, mark, done) = (
                registers[record],
                registers[record + 1],
                registers[record + 2],
            );
            let iter = if mark.is_empty() {
                let index = done.as_int32().unwrap_or(i32::MAX);
                if index == i32::MAX {
                    return Ok(());
                }
                cx.heap.vm.registers[record + 2] = Value::int32(i32::MAX);
                Iter::Array {
                    array: iterator.as_object().expect("an array"),
                    index: index as u32,
                }
            } else {
                if done == Value::TRUE {
                    return Ok(());
                }
                cx.heap.vm.registers[record + 2] = Value::TRUE;
                Iter::Protocol {
                    iterator,
                    next: mark,
                }
            };
            if insn.op == Opcode::IterClose {
                close(cx, &iter, Ok(()))?;
            } else {
                let thrown = cx.heap.vm.registers[at(insn.b)];
                let _ = close(cx, &iter, Err(Throw(thrown)));
            }
        }
        Opcode::IterCallNext => {
            let record = at(insn.b);
            let (iterator, next) = (
                cx.heap.vm.registers[record],
                cx.heap.vm.registers[record + 1],
            );
            let value = cx.heap.vm.registers[at(insn.c)];
            let result = super::call(cx, next, iterator, &[value])?;
            cx.heap.vm.registers[at(insn.a)] = result;
        }
        Opcode::IterCall => {
            let record = at(insn.b);
            let iterator = cx.heap.vm.registers[record];
            let value = cx.heap.vm.registers[at(insn.c)];
            // The lowering's kinds: 0 `return(value)`, 1 `throw(value)`,
            // 2 `return()`.
            let names = cx.realm.names;
            let name = if insn.imm == 1 {
                names.throw
            } else {
                names.return_
            };
            let method = object::get_method(cx, iterator, Names::key(name))?;
            let args: &[Value] = if insn.imm == 2 { &[] } else { &[value] };
            let (result, missing) = match method {
                Some(method) => (super::call(cx, method, iterator, args)?, false),
                None => (value, true),
            };
            let dst = at(insn.a);
            cx.heap.vm.registers[dst] = result;
            cx.heap.vm.registers[dst + 1] = Value::bool(missing);
        }
        Opcode::IterCheckObject => {
            let result = cx.heap.vm.registers[at(insn.a)];
            if result.as_object().is_none() {
                return Err(error::bad_iterator_result(
                    cx,
                    "iterator must return an object",
                    result,
                ));
            }
        }
        Opcode::IterStartAsync => {
            let iterable = cx.heap.vm.registers[at(insn.b)];
            let (iterator, next) = get_async_iterator(cx, iterable)?;
            let first = at(insn.a);
            cx.heap.vm.registers[first..first + 3].copy_from_slice(&[iterator, next, Value::FALSE]);
        }
        Opcode::IterNextRaw => {
            let record = at(insn.b);
            let (iterator, next) = (
                cx.heap.vm.registers[record],
                cx.heap.vm.registers[record + 1],
            );
            cx.heap.vm.registers[record + 2] = Value::TRUE;
            let result = super::call(cx, next, iterator, &[])?;
            cx.heap.vm.registers[at(insn.a)] = result;
        }
        Opcode::IterResult => {
            let record = at(insn.b);
            let result = cx.heap.vm.registers[at(insn.a)];
            let Some(result) = result.as_object() else {
                return Err(error::bad_iterator_result(
                    cx,
                    "iterator must return an object",
                    result,
                ));
            };
            let names = cx.realm.names;
            let done = object::get_property(cx, result, Names::key(names.done))?;
            let done = ops::to_boolean(cx.heap, done);
            // 14.7.5.6 ForIn/OfBodyEvaluation: a done result returns without
            // reading `value`, and the record stays done (no close).
            let value = if done {
                Value::UNDEFINED
            } else {
                object::get_property(cx, result, Names::key(names.value))?
            };
            if !done {
                cx.heap.vm.registers[record + 2] = Value::FALSE;
            }
            cx.heap.vm.registers[at(insn.a)] = value;
            cx.heap.vm.registers[at(insn.c)] = Value::bool(done);
        }
        _ => unreachable!("{} is not an iteration form", insn.op.name()),
    }
    Ok(())
}

/// The next value of the record at register `record`, and whether it is
/// done. A generic record is marked done before `next` runs, so a throw
/// from it (or from reading the result) leaves it done and unclosed.
fn record_next(cx: &mut Cx<'_>, record: usize) -> Result<(Value, bool), Throw> {
    let registers = &cx.heap.vm.registers;
    let (first, mark, state) = (
        registers[record],
        registers[record + 1],
        registers[record + 2],
    );
    if mark.is_empty() {
        let array = first.as_object().expect("an array");
        let index = state.as_int32().unwrap_or(i32::MAX) as u32;
        let length = cx.heap.array_length(array);
        if index >= length {
            cx.heap.vm.registers[record + 2] = Value::int32(i32::MAX);
            return Ok((Value::UNDEFINED, true));
        }
        let value = cx.heap.get_element(array, index);
        let value = if value.is_empty() {
            // An iterator whose `next` throws is done.
            cx.heap.vm.registers[record + 2] = Value::int32(i32::MAX);
            let key = object::index_key(cx, index)?;
            object::get_property(cx, array, key)?
        } else {
            value
        };
        cx.heap.vm.registers[record + 2] = Value::int32(index as i32 + 1);
        return Ok((value, false));
    }
    if state == Value::TRUE {
        return Ok((Value::UNDEFINED, true));
    }
    cx.heap.vm.registers[record + 2] = Value::TRUE;
    let mut iter = Iter::Protocol {
        iterator: first,
        next: mark,
    };
    match step(cx, &mut iter)? {
        Some(value) => {
            cx.heap.vm.registers[record + 2] = Value::FALSE;
            Ok((value, false))
        }
        None => Ok((Value::UNDEFINED, true)),
    }
}

/// `IteratorStep` on record `record`, for an array pattern's elision: the
/// result's `value` is not read. An array's own iterator reads the element in
/// `next` itself, so the fast record steps as usual.
fn record_skip(cx: &mut Cx<'_>, record: usize) -> Result<(), Throw> {
    let registers = &cx.heap.vm.registers;
    let (iterator, next, state) = (
        registers[record],
        registers[record + 1],
        registers[record + 2],
    );
    if next.is_empty() {
        return record_next(cx, record).map(drop);
    }
    if state == Value::TRUE {
        return Ok(());
    }
    cx.heap.vm.registers[record + 2] = Value::TRUE;
    error::tick(cx)?;
    let result = match native_step(cx, iterator, next) {
        Some(stepped) => match stepped? {
            Stepped::Value(_) => {
                cx.heap.vm.registers[record + 2] = Value::FALSE;
                return Ok(());
            }
            Stepped::Done(_) => return Ok(()),
            Stepped::Result(result) => result,
        },
        None => super::call_next(cx, next, iterator)?,
    };
    let Some(result) = result.as_object() else {
        return Err(error::bad_iterator_result(
            cx,
            "iterator must return an object",
            result,
        ));
    };
    cx.heap.roots().push(Value::object(result));
    let done = object::get_property(cx, result, Names::key(cx.realm.names.done))?;
    if !ops::to_boolean(cx.heap, done) {
        cx.heap.vm.registers[record + 2] = Value::FALSE;
    }
    Ok(())
}

/// `GetIterator(value, async)`: the iterator and its `next`, rooted.
pub(crate) fn get_async_iterator(cx: &mut Cx<'_>, value: Value) -> Result<(Value, Value), Throw> {
    let key = WellKnown::key(cx.realm.symbols.async_iterator);
    let method = object::get_method(cx, value, key)?;
    let Some(method) = method else {
        // QuickJS calls the `@@iterator` value unchecked here.
        let key = WellKnown::key(cx.realm.symbols.iterator);
        let method = property::get(cx, value, key)?;
        if !ops::is_callable(cx.heap, method) {
            return Err(error::worded(cx, "not a function", |cx| {
                format!("{} is not async iterable", wording::shown(cx, value))
            }));
        }
        cx.heap.roots().push(method);
        let sync = from_method(cx, value, method)?;
        let Iter::Protocol { iterator, next } = sync else {
            unreachable!()
        };
        let wrapper = crate::builtins::async_from_sync_iterator(cx, iterator, next)?;
        cx.heap.roots().push(wrapper);
        let next = property::get(cx, wrapper, Names::key(cx.realm.names.next))?;
        cx.heap.roots().push(next);
        return Ok((wrapper, next));
    };
    cx.heap.roots().push(method);
    match from_method(cx, value, method)? {
        Iter::Protocol { iterator, next } => Ok((iterator, next)),
        Iter::Array { .. } => unreachable!(),
    }
}
