//! `Iterator.zip` and `Iterator.zipKeyed` (the joint iteration proposal): an
//! Iterator Helper that steps several iterators together.
//!
//! The mode is in the helper's callback slot and its count slot holds how
//! many iterators there are. After the fixed slots come the keys (`zipKeyed`,
//! else `undefined`) and, per iterator, the iterator, its `next` and its
//! padding. A finished iterator's slot is `undefined`.

use alloc::vec;
use alloc::vec::Vec;

use super::iterator_helpers::{
    self as helpers, CALLBACK, CONCAT_ITEMS, COUNT, Failure, Kind, flattenable,
};
use crate::heap::object::ObjectKind;
use crate::runtime::{Names, WellKnown};
use crate::value::{ObjectId, Value};
use crate::vm::native::CallSite;
use crate::vm::object as internal;
use crate::vm::{Cx, Throw, error, iter, ops, property};

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
enum Mode {
    Shortest = 0,
    Longest = 1,
    Strict = 2,
}

/// The keys slot, and the first of the (iterator, `next`, padding) triples.
const KEYS: usize = CONCAT_ITEMS;
const ITEMS: usize = CONCAT_ITEMS + 1;
const ITEM: usize = 3;

struct Item {
    iterator: Value,
    next: Value,
    padding: Value,
}

fn root(cx: &mut Cx<'_>, value: Value) {
    cx.heap.roots().push(value);
}

fn unread(iterator: Value) -> iter::Iter {
    iter::Iter::Protocol {
        iterator,
        next: Value::UNDEFINED,
    }
}

/// `IteratorCloseAll(iterators, completion)`: in reverse order; the first
/// failure is the result. The `undefined` entries are not open.
fn close_all(
    cx: &mut Cx<'_>,
    iterators: &[Value],
    mut completion: Result<(), Throw>,
) -> Result<(), Throw> {
    for &iterator in iterators.iter().rev() {
        if iterator.is_undefined() {
            continue;
        }
        if let Err(Throw(thrown)) = completion {
            root(cx, thrown);
        }
        completion = iter::close(cx, &unread(iterator), completion);
    }
    completion
}

/// `IfAbruptCloseIterators`.
fn close_on_error<T>(
    cx: &mut Cx<'_>,
    iterators: &[Value],
    result: Result<T, Throw>,
) -> Result<T, Throw> {
    match result {
        Ok(value) => Ok(value),
        Err(throw) => match close_all(cx, iterators, Err(throw)) {
            Err(throw) => Err(throw),
            Ok(()) => unreachable!("close rethrows"),
        },
    }
}

/// The options both forms read: the mode, and the padding option when the
/// mode is `longest`.
fn options(cx: &mut Cx<'_>, options: Value) -> Result<(Mode, Value), Throw> {
    if options.is_undefined() {
        return Ok((Mode::Shortest, Value::UNDEFINED));
    }
    let Some(object) = options.as_object() else {
        return Err(error::type_error(cx, "options must be an object"));
    };
    let key = property_key(cx, "mode")?;
    let mode = internal::get_property(cx, object, key)?;
    let mode = if mode.is_undefined() {
        Mode::Shortest
    } else {
        let text = mode.as_string().map(|text| cx.heap.string_text(text));
        match text.as_deref() {
            Some("shortest") => Mode::Shortest,
            Some("longest") => Mode::Longest,
            Some("strict") => Mode::Strict,
            _ => return Err(error::type_error(cx, "invalid mode")),
        }
    };
    let mut padding = Value::UNDEFINED;
    if mode == Mode::Longest {
        let key = property_key(cx, "padding")?;
        padding = internal::get_property(cx, object, key)?;
        if !padding.is_undefined() && padding.as_object().is_none() {
            return Err(error::type_error(cx, "padding must be an object"));
        }
        root(cx, padding);
    }
    Ok((mode, padding))
}

fn property_key(cx: &mut Cx<'_>, name: &str) -> Result<crate::PropertyKey, Throw> {
    cx.heap
        .property_key(name)
        .map_err(|error| error::heap_error(cx, error))
}

/// `GetIterator(value, sync)`.
fn get_iterator(cx: &mut Cx<'_>, value: Value) -> Result<(Value, Value), Throw> {
    let key = WellKnown::key(cx.realm.symbols.iterator);
    let Some(method) = internal::get_method(cx, value, key)? else {
        return Err(error::type_error(cx, "not iterable"));
    };
    root(cx, method);
    let iterator = crate::vm::call(cx, method, value, &[])?;
    if iterator.as_object().is_none() {
        return Err(error::type_error(cx, "not an object"));
    }
    root(cx, iterator);
    let next = property::get(cx, iterator, Names::key(cx.realm.names.next))?;
    root(cx, next);
    Ok((iterator, next))
}

/// `Iterator.zip(iterables, options)`.
pub(super) fn zip(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    let iterables = site.arg(cx, 0);
    if iterables.as_object().is_none() {
        return Err(error::type_error(cx, "not an object"));
    }
    let argument = site.arg(cx, 1);
    let (mode, padding_option) = options(cx, argument)?;
    let (input, input_next) = get_iterator(cx, iterables)?;
    let mut items: Vec<Item> = Vec::new();
    loop {
        error::tick(cx)?;
        let open: Vec<Value> = items.iter().map(|item| item.iterator).collect();
        let next = helpers::step_value(cx, input, input_next);
        let Some(value) = close_on_error(cx, &open, next)? else {
            break;
        };
        let item = flattenable(cx, value, false);
        let mut with_input = vec![input];
        with_input.extend(open);
        let (iterator, next) = close_on_error(cx, &with_input, item)?;
        items.push(Item {
            iterator,
            next,
            padding: Value::UNDEFINED,
        });
    }
    if mode == Mode::Longest && !padding_option.is_undefined() {
        let open: Vec<Value> = items.iter().map(|item| item.iterator).collect();
        let padding = get_iterator(cx, padding_option);
        let (padding, padding_next) = close_on_error(cx, &open, padding)?;
        let mut using = true;
        for item in &mut items {
            if !using {
                break;
            }
            let next = helpers::step_value(cx, padding, padding_next);
            match close_on_error(cx, &open, next)? {
                Some(value) => item.padding = value,
                None => using = false,
            }
        }
        if using {
            let closed = iter::close(cx, &unread(padding), Ok(()));
            close_on_error(cx, &open, closed)?;
        }
    }
    create(cx, mode, Value::UNDEFINED, items)
}

/// `Iterator.zipKeyed(iterables, options)`.
pub(super) fn zip_keyed(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    let Some(iterables) = site.arg(cx, 0).as_object() else {
        return Err(error::type_error(cx, "not an object"));
    };
    let argument = site.arg(cx, 1);
    let (mode, padding_option) = options(cx, argument)?;
    let all_keys = internal::own_property_keys(cx, iterables)?;
    let mut keys = Vec::new();
    let mut items: Vec<Item> = Vec::new();
    for key in all_keys {
        let open: Vec<Value> = items.iter().map(|item| item.iterator).collect();
        let descriptor = internal::get_own_property(cx, iterables, key);
        let descriptor = close_on_error(cx, &open, descriptor)?;
        if !descriptor.is_some_and(|descriptor| descriptor.enumerable == Some(true)) {
            continue;
        }
        let value = internal::get(cx, iterables, key, Value::object(iterables));
        let value = close_on_error(cx, &open, value)?;
        if value.is_undefined() {
            continue;
        }
        root(cx, value);
        let item = flattenable(cx, value, false);
        let (iterator, next) = close_on_error(cx, &open, item)?;
        keys.push(key);
        items.push(Item {
            iterator,
            next,
            padding: Value::UNDEFINED,
        });
    }
    if let Some(padding) = padding_option.as_object() {
        let open: Vec<Value> = items.iter().map(|item| item.iterator).collect();
        for (item, &key) in items.iter_mut().zip(&keys) {
            let value = internal::get(cx, padding, key, padding_option);
            item.padding = close_on_error(cx, &open, value)?;
            root(cx, item.padding);
        }
    }
    let list = internal::array_create(cx, 0)?;
    root(cx, Value::object(list));
    for key in keys {
        cx.heap
            .push_element(list, crate::vm::proxy::key_value(key))
            .map_err(|error| error::heap_error(cx, error))?;
    }
    create(cx, mode, Value::object(list), items)
}

/// The helper over `items`.
fn create(cx: &mut Cx<'_>, mode: Mode, keys: Value, items: Vec<Item>) -> Result<Value, Throw> {
    let mut slots = helpers::slots(Kind::Zip);
    slots[CALLBACK] = Value::int32(mode as i32);
    slots[COUNT] = Value::int32(items.len() as i32);
    slots.push(keys);
    for item in items {
        slots.extend([item.iterator, item.next, item.padding]);
    }
    helpers::alloc_helper(cx, &slots)
}

/// The iterators still open, in order.
fn open_iterators(cx: &Cx<'_>, helper: ObjectId) -> Vec<Value> {
    cx.heap.internal(helper).slots[ITEMS..]
        .chunks(ITEM)
        .map(|item| item[0])
        .filter(|iterator| !iterator.is_undefined())
        .collect()
}

/// `return` of a zip: closes what is open.
pub(super) fn close(cx: &mut Cx<'_>, helper: ObjectId) -> Result<(), Throw> {
    let open = open_iterators(cx, helper);
    for &iterator in &open {
        root(cx, iterator);
    }
    close_all(cx, &open, Ok(()))
}

/// Removes iterator `position` from the open ones.
fn remove(cx: &mut Cx<'_>, helper: ObjectId, position: usize) {
    cx.heap
        .set_internal_slot(helper, ITEMS + position * ITEM, Value::UNDEFINED);
}

/// Closes the open iterators with `completion` and ends the helper's closure.
fn finish(
    cx: &mut Cx<'_>,
    helper: ObjectId,
    completion: Result<(), Throw>,
) -> Result<Option<Value>, Failure> {
    let open = open_iterators(cx, helper);
    for &iterator in &open {
        root(cx, iterator);
    }
    close_all(cx, &open, completion)
        .map(|()| None)
        .map_err(Failure::NoClose)
}

/// One step of the `IteratorZip` closure.
pub(super) fn step(cx: &mut Cx<'_>, helper: ObjectId) -> Result<Option<Value>, Failure> {
    let count = cx.heap.internal_slot(helper, COUNT).as_int32().unwrap_or(0) as usize;
    if count == 0 {
        return Ok(None);
    }
    let mode = match cx.heap.internal_slot(helper, CALLBACK).as_int32() {
        Some(1) => Mode::Longest,
        Some(2) => Mode::Strict,
        _ => Mode::Shortest,
    };
    let results = internal::array_create(cx, 0).map_err(Failure::NoClose)?;
    root(cx, Value::object(results));
    for position in 0..count {
        let at = ITEMS + position * ITEM;
        let iterator = cx.heap.internal_slot(helper, at);
        let value = if iterator.is_undefined() {
            cx.heap.internal_slot(helper, at + 2)
        } else {
            let next = cx.heap.internal_slot(helper, at + 1);
            root(cx, iterator);
            match helpers::step_value(cx, iterator, next) {
                Err(throw) => {
                    remove(cx, helper, position);
                    return finish(cx, helper, Err(throw));
                }
                Ok(Some(value)) => value,
                Ok(None) => {
                    remove(cx, helper, position);
                    match mode {
                        Mode::Shortest => return finish(cx, helper, Ok(())),
                        Mode::Strict => return strict_end(cx, helper, position, count),
                        Mode::Longest => {
                            if open_iterators(cx, helper).is_empty() {
                                return Ok(None);
                            }
                            cx.heap.internal_slot(helper, at + 2)
                        }
                    }
                }
            }
        };
        root(cx, value);
        cx.heap
            .push_element(results, value)
            .map_err(|error| Failure::NoClose(error::heap_error(cx, error)))?;
    }
    let Some(keys) = cx.heap.internal_slot(helper, KEYS).as_object() else {
        return Ok(Some(Value::object(results)));
    };
    keyed_result(cx, keys, results)
        .map(Some)
        .map_err(Failure::Close)
}

/// In `strict` mode an iterator finished: all the others must, too.
fn strict_end(
    cx: &mut Cx<'_>,
    helper: ObjectId,
    position: usize,
    count: usize,
) -> Result<Option<Value>, Failure> {
    let mismatch = |cx: &mut Cx<'_>| error::type_error(cx, "iterators differ in length");
    if position != 0 {
        let throw = mismatch(cx);
        return finish(cx, helper, Err(throw));
    }
    for other in 1..count {
        let at = ITEMS + other * ITEM;
        let iterator = cx.heap.internal_slot(helper, at);
        let next = cx.heap.internal_slot(helper, at + 1);
        root(cx, iterator);
        match step_done(cx, iterator, next) {
            Err(throw) => {
                remove(cx, helper, other);
                return finish(cx, helper, Err(throw));
            }
            Ok(true) => remove(cx, helper, other),
            Ok(false) => {
                let throw = mismatch(cx);
                return finish(cx, helper, Err(throw));
            }
        }
    }
    Ok(None)
}

/// `IteratorStep`: whether the iterator is done; its value is not read.
fn step_done(cx: &mut Cx<'_>, iterator: Value, next: Value) -> Result<bool, Throw> {
    let result = crate::vm::call(cx, next, iterator, &[])?;
    let Some(result) = result.as_object() else {
        return Err(error::bad_iterator_result(
            cx,
            "iterator must return an object",
            result,
        ));
    };
    root(cx, Value::object(result));
    let done = internal::get_property(cx, result, Names::key(cx.realm.names.done))?;
    Ok(ops::to_boolean(cx.heap, done))
}

/// The results of a `zipKeyed` step as an object without a prototype.
fn keyed_result(cx: &mut Cx<'_>, keys: ObjectId, results: ObjectId) -> Result<Value, Throw> {
    let object = cx
        .heap
        .alloc_object(ObjectKind::Ordinary, None, 0)
        .map_err(|error| error::heap_error(cx, error))?;
    root(cx, Value::object(object));
    for position in 0..cx.heap.array_length(keys) {
        let key = cx.heap.get_element(keys, position);
        let key = ops::to_property_key(cx, key)?;
        let value = cx.heap.get_element(results, position);
        internal::create_data_property(cx, object, key, value)?;
    }
    Ok(Value::object(object))
}
