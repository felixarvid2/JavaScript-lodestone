//! The array builtins that call a function for each element, run by the loop.
//!
//! A builtin that calls back leaves the loop, and each of its calls enters a
//! new one: that costs more than a short callback's body. Called by the loop
//! on an array with a bytecode callback, these keep their state in a [`Walk`]
//! instead: the callback's frame is pushed like that of any call, marked
//! [`frame_flags::WALK`], and its return takes the next step.
//!
//! The walk's registers follow the call's window (`this`, then the
//! arguments): the result or accumulator, the element, and the callback's
//! window. All are below `top` while the callback runs, so they are roots;
//! the array and the callback are in the call's window, which nothing writes.

use super::super::NativeSite;
use super::*;
use crate::builtins::array;

/// Which builtin walks.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    ForEach,
    Every,
    Some,
    Map,
    Filter,
    Find,
    FindIndex,
    FindLast,
    FindLastIndex,
    Reduce,
    ReduceRight,
}

impl Kind {
    fn of(native: Native) -> Option<Kind> {
        Some(match native {
            Native::ArrayForEach => Kind::ForEach,
            Native::ArrayEvery => Kind::Every,
            Native::ArraySome => Kind::Some,
            Native::ArrayMap => Kind::Map,
            Native::ArrayFilter => Kind::Filter,
            Native::ArrayFind => Kind::Find,
            Native::ArrayFindIndex => Kind::FindIndex,
            Native::ArrayFindLast => Kind::FindLast,
            Native::ArrayFindLastIndex => Kind::FindLastIndex,
            Native::ArrayReduce => Kind::Reduce,
            Native::ArrayReduceRight => Kind::ReduceRight,
            _ => return None,
        })
    }

    fn backwards(self) -> bool {
        matches!(
            self,
            Kind::FindLast | Kind::FindLastIndex | Kind::ReduceRight
        )
    }

    /// Whether a hole is an element, read through the prototypes.
    fn visits_holes(self) -> bool {
        matches!(
            self,
            Kind::Find | Kind::FindIndex | Kind::FindLast | Kind::FindLastIndex
        )
    }

    fn reduces(self) -> bool {
        matches!(self, Kind::Reduce | Kind::ReduceRight)
    }
}

/// A builtin's walk over an array, between two calls of its callback.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Walk {
    kind: Kind,
    /// Its call was a tail call: its result is its caller's.
    tail: bool,
    /// The callback's `this`.
    receiver: Value,
    array: ObjectId,
    function: ObjectId,
    bytecode: BytecodeId,
    /// The first register after the call's window.
    state: u32,
    length: u32,
    /// Elements passed so far.
    step: u32,
    /// Elements `filter` kept.
    kept: u32,
    return_pc: u32,
    return_dst: u32,
}

/// The walk's registers, from `Walk::state`.
const RESULT: usize = 0;
const ELEMENT: usize = 1;
const WINDOW: usize = 2;
/// The most registers a walk uses before the callback's own.
const REGISTERS: usize = WINDOW + 5;

/// What a step did.
enum Step {
    /// The callback's frame is on top.
    Called,
    /// The builtin's result.
    Done(Value),
}

/// Starts the walk that `native` makes when the loop calls it with its window
/// at `at`; `None`, with nothing done, when it must run as a native.
#[inline(never)]
#[allow(clippy::too_many_arguments)]
pub(super) fn start<'a>(
    cx: &mut Cx<'_>,
    caller_end: u32,
    native: Native,
    function: Value,
    at: usize,
    this: Value,
    argc: usize,
    pc: usize,
    dst: u32,
    tail: bool,
) -> Option<Called<'a>> {
    let kind = Kind::of(native)?;
    let array = this.as_object()?;
    if cx.heap.object_kind(array) != ObjectKind::Array || argc == 0 {
        return None;
    }
    let Callee::Bytecode(callback, bytecode) = callee(cx.heap, cx.heap.vm.registers[at + 1]) else {
        return None;
    };
    // An empty array's `reduce` without a first value throws.
    if kind.reduces() && argc < 2 {
        return None;
    }
    let state = at + 1 + argc;
    if !cx.heap.vm.reserve(state + REGISTERS) {
        return None;
    }
    let registers = &mut cx.heap.vm.registers;
    registers[at] = this;
    let argument = if argc > 1 {
        registers[at + 2]
    } else {
        Value::UNDEFINED
    };
    registers[state + RESULT] = if kind.reduces() {
        argument
    } else {
        Value::UNDEFINED
    };
    registers[state + ELEMENT..state + REGISTERS].fill(Value::UNDEFINED);
    cx.heap.vm.top = cx.heap.vm.top.max((state + REGISTERS) as u32);
    cx.heap.vm.natives.push(NativeSite {
        depth: cx.heap.vm.frames.len() as u32,
        pc: pc as u32 - 1,
        callee: function,
    });
    let length = cx.heap.array_length(array);
    cx.heap.vm.walks.push(Walk {
        kind,
        tail,
        receiver: if kind.reduces() {
            Value::UNDEFINED
        } else {
            argument
        },
        array,
        function: callback,
        bytecode,
        state: state as u32,
        length,
        step: 0,
        kept: 0,
        return_pc: pc as u32,
        return_dst: dst,
    });
    let outer = core::mem::replace(&mut cx.site_pc, pc as u32);
    let first = match kind {
        Kind::Map => make_result(cx, array, length, state),
        Kind::Filter => make_result(cx, array, 0, state),
        _ => Ok(()),
    }
    .and_then(|()| step(cx));
    cx.site_pc = outer;
    Some(match first {
        Ok(Step::Called) => Called::Resume(entered(cx)),
        Ok(Step::Done(value)) => {
            end(cx);
            complete_call(cx, caller_end, Ok(value), tail)
        }
        Err(throw) => {
            end(cx);
            complete_call(cx, caller_end, Err(throw), tail)
        }
    })
}

/// `ArraySpeciesCreate(array, length)`, into the walk's result register.
fn make_result(cx: &mut Cx<'_>, array: ObjectId, length: u32, state: usize) -> Result<(), Throw> {
    let mark = cx.heap.roots().mark();
    let result = array::species_create(cx, array, u64::from(length));
    cx.heap.roots().truncate(mark);
    cx.heap.vm.registers[state + RESULT] = Value::object(result?);
    Ok(())
}

/// The walk is over, or a throw leaves it.
#[inline]
pub(super) fn end(cx: &mut Cx<'_>) {
    cx.heap.vm.walks.pop();
    cx.heap.vm.natives.pop();
}

/// The loop's continuation at the start of the frame a step pushed.
#[inline]
fn entered(cx: &Cx<'_>) -> Resume {
    let base = top_frame(&cx.heap.vm.frames).base;
    Resume {
        pc: 0,
        dst: base,
        value: cx.heap.vm.registers[base as usize],
    }
}

/// The callback of the innermost walk returned `value`, its frame popped.
#[inline(never)]
pub(super) fn returned(cx: &mut Cx<'_>, value: Value) -> Result<Returned, Throw> {
    let walk = *cx.heap.vm.walks.last().expect("a walk");
    let next = match take(cx, &walk, value) {
        Ok(None) => step(cx),
        Ok(Some(value)) => Ok(Step::Done(value)),
        Err(throw) => Err(throw),
    };
    match next {
        Ok(Step::Called) => Ok(Returned::Resume(entered(cx))),
        Ok(Step::Done(value)) => {
            end(cx);
            if walk.tail {
                return finish_return(cx, value);
            }
            Ok(Returned::Resume(Resume {
                pc: walk.return_pc,
                dst: walk.return_dst,
                value,
            }))
        }
        Err(throw) => failed(cx, &walk, throw),
    }
}

/// A step threw: the builtin's call throws, in its caller's frame.
#[cold]
#[inline(never)]
fn failed(cx: &mut Cx<'_>, walk: &Walk, Throw(thrown): Throw) -> Result<Returned, Throw> {
    end(cx);
    let caller = top_frame(&cx.heap.vm.frames);
    let unit = cx.unit(caller.unit);
    raise_top(cx, frame_end(&caller, &unit));
    error::place_frame(cx, thrown, &unit, walk.return_pc);
    if cx.heap.vm.interrupted {
        return Ok(Returned::Exit(Err(unwind_uncatchable(cx, thrown))));
    }
    // An error here has already left the entry frame.
    Ok(unwind_catchable(cx, thrown, walk.return_pc as usize)
        .unwrap_or_else(|throw| Returned::Exit(Err(throw))))
}

/// Uses what the callback returned for the element of the last step: the
/// builtin's result when it ends the walk.
#[inline]
fn take(cx: &mut Cx<'_>, walk: &Walk, value: Value) -> Result<Option<Value>, Throw> {
    let state = walk.state as usize;
    let index = || {
        if walk.kind.backwards() {
            walk.length - walk.step
        } else {
            walk.step - 1
        }
    };
    let result = |cx: &Cx<'_>| {
        cx.heap.vm.registers[state + RESULT]
            .as_object()
            .expect("the result")
    };
    match walk.kind {
        Kind::ForEach => {}
        Kind::Reduce | Kind::ReduceRight => cx.heap.vm.registers[state + RESULT] = value,
        Kind::Map => {
            let mark = cx.heap.roots().mark();
            cx.heap.roots().push(value);
            let result = result(cx);
            at(cx, walk.return_pc as usize, |cx| {
                array::create_at(cx, result, u64::from(index()), value)
            })?;
            cx.heap.roots().truncate(mark);
        }
        Kind::Every => {
            if !ops::to_boolean(cx.heap, value) {
                return Ok(Some(Value::FALSE));
            }
        }
        _ if !ops::to_boolean(cx.heap, value) => {}
        Kind::Some => return Ok(Some(Value::TRUE)),
        Kind::Filter => {
            let element = cx.heap.vm.registers[state + ELEMENT];
            let result = result(cx);
            at(cx, walk.return_pc as usize, |cx| {
                array::create_at(cx, result, u64::from(walk.kept), element)
            })?;
            cx.heap.vm.walks.last_mut().expect("a walk").kept += 1;
        }
        Kind::Find | Kind::FindLast => return Ok(Some(cx.heap.vm.registers[state + ELEMENT])),
        Kind::FindIndex | Kind::FindLastIndex => {
            return Ok(Some(number::number(f64::from(index()))));
        }
    }
    Ok(None)
}

/// Calls the callback for the next element, or ends.
#[inline]
fn step(cx: &mut Cx<'_>) -> Result<Step, Throw> {
    loop {
        let walk = cx.heap.vm.walks.last_mut().expect("a walk");
        let state = walk.state as usize;
        if walk.step >= walk.length {
            let kind = walk.kind;
            return Ok(Step::Done(match kind {
                Kind::ForEach | Kind::Find | Kind::FindLast => Value::UNDEFINED,
                Kind::Every => Value::TRUE,
                Kind::Some => Value::FALSE,
                Kind::FindIndex | Kind::FindLastIndex => Value::int32(-1),
                Kind::Map | Kind::Filter | Kind::Reduce | Kind::ReduceRight => {
                    cx.heap.vm.registers[state + RESULT]
                }
            }));
        }
        walk.step += 1;
        let walk = *walk;
        let index = if walk.kind.backwards() {
            walk.length - walk.step
        } else {
            walk.step - 1
        };
        let mut element = cx.heap.get_element(walk.array, index);
        if element.is_empty() {
            let found = at(cx, walk.return_pc as usize, |cx| {
                missing(cx, walk.array, index, walk.kind.visits_holes())
            })?;
            let Some(found) = found else { continue };
            element = found;
        }
        let base = state + WINDOW;
        let position = match i32::try_from(index) {
            Ok(index) => Value::int32(index),
            Err(_) => number::number(f64::from(index)),
        };
        let registers = &mut cx.heap.vm.registers;
        registers[state + ELEMENT] = element;
        let array = Value::object(walk.array);
        let argc = if walk.kind.reduces() {
            let window: &mut [Value; 5] = (&mut registers[base..base + 5])
                .try_into()
                .expect("a window");
            *window = [Value::UNDEFINED, Value::UNDEFINED, element, position, array];
            registers[base + 1] = registers[state + RESULT];
            4
        } else {
            let window: &mut [Value; 4] = (&mut registers[base..base + 4])
                .try_into()
                .expect("a window");
            *window = [walk.receiver, element, position, array];
            3
        };
        let frame = Frame {
            unit: cx.heap.bytecode_unit(walk.bytecode),
            function: walk.function,
            bytecode: walk.bytecode,
            base: base as u32,
            return_pc: walk.return_pc,
            return_dst: walk.return_dst,
            argc,
            flags: frame_flags::WALK,
        };
        let unit = cx.unit(frame.unit);
        if let Err(throw) = enter_frame(cx, &unit, &frame, walk.receiver) {
            // An async callback's promise is what the call returns.
            let value = entry_failed(cx, &unit, throw, false)?;
            if let Some(done) = take(cx, &walk, value)? {
                return Ok(Step::Done(done));
            }
            continue;
        }
        return Ok(Step::Called);
    }
}

/// The element `index` of an array that stores none there: read through the
/// prototypes when `hole` or when one has it.
#[cold]
#[inline(never)]
fn missing(
    cx: &mut Cx<'_>,
    array: ObjectId,
    index: u32,
    hole: bool,
) -> Result<Option<Value>, Throw> {
    error::tick(cx)?;
    let mark = cx.heap.roots().mark();
    let value = if hole {
        array::get_at(cx, array, u64::from(index)).map(Some)
    } else {
        array::present_at(cx, array, u64::from(index))
    };
    cx.heap.roots().truncate(mark);
    value
}
