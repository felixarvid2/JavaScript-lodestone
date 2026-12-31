//! Error objects the loop and the natives throw: an ordinary object flagged
//! `ERROR`, with the kind's prototype and an own `message`; `name` lives on the
//! prototype. Each keeps its `Name: message` header and QuickJS's backtrace
//! text, captured when it is made, under two private keys that the
//! `Error.prototype.stack` accessor joins.

use alloc::{
    borrow::{Cow, ToOwned},
    format,
    string::String,
    vec::Vec,
};
use core::fmt::Write;

use super::embedder::ShownFile;
use super::{Cx, Throw, frame_flags, wording};
use crate::heap::atom::PropertyKey;
use crate::heap::{Heap, HeapError};
use crate::runtime::{Intrinsic, Names, Realm};
use crate::shape::PropertyFlags;
use crate::value::{ObjectId, StringId, Value};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    Error,
    Eval,
    Range,
    Reference,
    Syntax,
    Type,
    Internal,
    Uri,
    Aggregate,
    Suppressed,
}

impl ErrorKind {
    pub const ALL: [ErrorKind; 10] = [
        ErrorKind::Error,
        ErrorKind::Eval,
        ErrorKind::Range,
        ErrorKind::Reference,
        ErrorKind::Syntax,
        ErrorKind::Type,
        ErrorKind::Internal,
        ErrorKind::Uri,
        ErrorKind::Aggregate,
        ErrorKind::Suppressed,
    ];

    pub const fn name(self) -> &'static str {
        match self {
            ErrorKind::Error => "Error",
            ErrorKind::Eval => "EvalError",
            ErrorKind::Range => "RangeError",
            ErrorKind::Reference => "ReferenceError",
            ErrorKind::Syntax => "SyntaxError",
            ErrorKind::Type => "TypeError",
            ErrorKind::Internal => "InternalError",
            ErrorKind::Uri => "URIError",
            ErrorKind::Aggregate => "AggregateError",
            ErrorKind::Suppressed => "SuppressedError",
        }
    }

    pub const fn prototype(self) -> Intrinsic {
        match self {
            ErrorKind::Error => Intrinsic::ErrorPrototype,
            ErrorKind::Eval => Intrinsic::EvalErrorPrototype,
            ErrorKind::Range => Intrinsic::RangeErrorPrototype,
            ErrorKind::Reference => Intrinsic::ReferenceErrorPrototype,
            ErrorKind::Syntax => Intrinsic::SyntaxErrorPrototype,
            ErrorKind::Type => Intrinsic::TypeErrorPrototype,
            ErrorKind::Internal => Intrinsic::InternalErrorPrototype,
            ErrorKind::Uri => Intrinsic::UriErrorPrototype,
            ErrorKind::Aggregate => Intrinsic::AggregateErrorPrototype,
            ErrorKind::Suppressed => Intrinsic::SuppressedErrorPrototype,
        }
    }
}

/// Where in which source an error is: a syntax error's file, line and
/// column (one-based).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Location<'a> {
    pub file: &'a str,
    pub line: u32,
    pub column: u32,
}

/// A new error object of `kind`; `message` must be rooted (or not a heap
/// value) by the caller.
pub(crate) fn new_error(
    cx: &mut Cx<'_>,
    kind: ErrorKind,
    message: Value,
) -> Result<Value, HeapError> {
    new_error_at(cx, kind, message, None, 0)
}

/// [`new_error`] located at `location` (its `fileName`, `lineNumber` and
/// `columnNumber`, and the first line of its `stack`), with the running
/// frames' backtrace after it but the `omit` innermost ([`add_stack_at`]).
pub(crate) fn new_error_at(
    cx: &mut Cx<'_>,
    kind: ErrorKind,
    message: Value,
    location: Option<Location<'_>>,
    omit: usize,
) -> Result<Value, HeapError> {
    let prototype = cx.realm.intrinsic(kind.prototype());
    let heap = &mut *cx.heap;
    let mark = heap.roots().mark();
    heap.roots().push(message);
    let result = (|| {
        let object = heap.alloc_object(crate::ObjectKind::Ordinary, Some(prototype), 1)?;
        heap.set_object_flag(object, crate::heap::object::flags::ERROR);
        if !message.is_undefined() {
            let key = Names::key(cx.realm.names.message);
            heap.add_property(object, key, PropertyFlags::data(true, false, true), message)?;
        }
        Ok(object)
    })();
    let result = result.and_then(|object| {
        cx.heap.roots().push(Value::object(object));
        add_stack_at(cx, object, false, location, omit).map(|()| Value::object(object))
    });
    cx.heap.roots().truncate(mark);
    result
}

/// An error object of `kind` with neither message nor backtrace: QuickJS's
/// internal `AggregateError` of `Promise.any`, made by
/// `JS_NewObjectProtoClass` without a backtrace.
pub(crate) fn new_bare_error(cx: &mut Cx<'_>, kind: ErrorKind) -> Result<Value, HeapError> {
    let prototype = cx.realm.intrinsic(kind.prototype());
    let object = cx
        .heap
        .alloc_object(crate::ObjectKind::Ordinary, Some(prototype), 1)?;
    cx.heap
        .set_object_flag(object, crate::heap::object::flags::ERROR);
    Ok(Value::object(object))
}

/// The `error` and `suppressed` properties of a `SuppressedError`; the
/// caller roots all three.
pub(crate) fn add_suppressed(
    cx: &mut Cx<'_>,
    object: ObjectId,
    error: Value,
    suppressed: Value,
) -> Result<(), Throw> {
    let names = cx.realm.names;
    let flags = PropertyFlags::data(true, false, true);
    for (name, value) in [(names.error, error), (names.suppressed, suppressed)] {
        cx.heap
            .add_property(object, Names::key(name), flags, value)
            .map_err(|failure| heap_error(cx, failure))?;
    }
    Ok(())
}

/// The `SuppressedError` that disposal makes when a second disposer throws;
/// the caller roots both values.
#[cold]
#[inline(never)]
pub(crate) fn new_suppressed(
    cx: &mut Cx<'_>,
    error: Value,
    suppressed: Value,
) -> Result<Value, Throw> {
    let prototype = cx.realm.intrinsic(Intrinsic::SuppressedErrorPrototype);
    let object = cx
        .heap
        .alloc_object(crate::ObjectKind::Ordinary, Some(prototype), 2)
        .map_err(|failure| heap_error(cx, failure))?;
    cx.heap
        .set_object_flag(object, crate::heap::object::flags::ERROR);
    cx.heap.roots().push(Value::object(object));
    add_suppressed(cx, object, error, suppressed)?;
    add_stack(cx, object, false).map_err(|failure| heap_error(cx, failure))?;
    Ok(Value::object(object))
}

/// The lines a backtrace lists at most while `Error.stackTraceLimit` is not
/// a number (V8 takes 10; this keeps what QuickJS-shaped code expects).
pub(crate) const STACK_TRACE_LIMIT: usize = 64;

/// The largest `Error.stackTraceLimit` that counts.
const STACK_TRACE_CAP: f64 = 10_000.0;

/// QuickJS's `build_backtrace`: the bytecode frames, innermost first, as
/// `    at name (file:line:column)` lines, kept for the `stack` accessor of
/// the error `object`, which the caller roots. A frame whose current
/// instruction is unknown has no position.
///
/// A native running (called from the innermost frame) is listed first as
/// `    at name (native)`, unless `skip_native` (an Error constructor, which
/// QuickJS's `BACKTRACE_FLAG_SKIP_FIRST_LEVEL` leaves out). When the
/// innermost frame's instruction is unknown (the loop itself throws), the
/// loop's unwind fills its position in later ([`place_frame`]).
pub(crate) fn add_stack(
    cx: &mut Cx<'_>,
    object: ObjectId,
    skip_native: bool,
) -> Result<(), HeapError> {
    add_stack_at(cx, object, skip_native, None, 0)
}

/// [`add_stack`] after QuickJS's `build_backtrace` with a `filename`: the
/// location's own `fileName`, `lineNumber` and `columnNumber` (writable,
/// configurable), and the backtrace's first line; the running frames follow
/// but the `omit` innermost (`usize::MAX`: an error of a source no frame
/// runs; one: an error of a script's declaration prologue, which QuickJS
/// checks in `js_closure2` before the script's frame exists).
pub(crate) fn add_stack_at(
    cx: &mut Cx<'_>,
    object: ObjectId,
    skip_native: bool,
    location: Option<Location<'_>>,
    omit: usize,
) -> Result<(), HeapError> {
    if let Some(Location { file, line, column }) = location {
        let names = cx.realm.names;
        let flags = PropertyFlags::data(true, false, true);
        let file = cx.heap.alloc_string(file)?;
        cx.heap.add_property(
            object,
            Names::key(names.file_name),
            flags,
            Value::string(file),
        )?;
        cx.heap.add_property(
            object,
            Names::key(names.line_number),
            flags,
            Value::int32(line as i32),
        )?;
        cx.heap.add_property(
            object,
            Names::key(names.column_number),
            flags,
            Value::int32(column as i32),
        )?;
    }
    let trace = backtrace(cx, skip_native, location, omit, None);
    let text = trace_string(cx, &trace.text)?;
    set_captured_stack(cx, object, text)?;
    let header = stack_header(cx, object);
    set_stack_header(cx, object, &header)?;
    cx.heap.vm.unpositioned =
        (!trace.unpositioned.is_empty()).then_some((object, trace.unpositioned));
    Ok(())
}

/// Keeps `stack` as the text of the error `object`, which the caller roots.
pub(crate) fn set_captured_stack(
    cx: &mut Cx<'_>,
    object: ObjectId,
    stack: Value,
) -> Result<(), HeapError> {
    let key = PropertyKey::symbol(cx.realm.error_stack);
    let mark = cx.heap.roots().mark();
    cx.heap.roots().push(stack);
    let result = cx
        .heap
        .add_property(object, key, PropertyFlags::data(true, false, true), stack);
    cx.heap.roots().truncate(mark);
    result
}

/// The `Name: message` line that starts an error's `stack`, as
/// `Error.prototype.toString` joins them, read without running code: only
/// strings in data properties count, so a getter or a proxy in the way
/// leaves `name` as `Error` and `message` empty.
pub(crate) fn stack_header(cx: &Cx<'_>, object: ObjectId) -> Vec<u16> {
    let read = |name: StringId| {
        let key = Names::key(name);
        let mut current = Some(object);
        while let Some(holder) = current {
            if let Some((slot, flags)) = cx.heap.lookup_own(holder, key) {
                if flags.has(PropertyFlags::ACCESSOR) {
                    return None;
                }
                let names = &cx.realm.names;
                let units = cx.units();
                let value =
                    super::property::peek_data(cx.heap, units, names, holder, key, (slot, flags));
                return value.as_string();
            }
            current = cx.heap.prototype_of(holder);
        }
        None
    };
    let units = |id: StringId| cx.heap.string(id).repr().units();
    let mut header: Vec<u16> = match read(cx.realm.names.name) {
        Some(name) => units(name).collect(),
        None => "Error".encode_utf16().collect(),
    };
    if let Some(message) = read(cx.realm.names.message)
        && cx.heap.string_len(message) != 0
    {
        if !header.is_empty() {
            header.extend(": ".encode_utf16());
        }
        header.extend(units(message));
    }
    header
}

/// Keeps `header` as the first line of the error `object`'s `stack`, in place
/// of an earlier one; the caller roots `object`.
pub(crate) fn set_stack_header(
    cx: &mut Cx<'_>,
    object: ObjectId,
    header: &[u16],
) -> Result<(), HeapError> {
    let key = PropertyKey::symbol(cx.realm.error_header);
    let text = Value::string(cx.heap.alloc_string_units(header)?);
    if let Some((slot, _)) = cx.heap.lookup_own(object, key) {
        cx.heap.set_slot(object, slot, text);
        return Ok(());
    }
    let mark = cx.heap.roots().mark();
    cx.heap.roots().push(text);
    let result = cx
        .heap
        .add_property(object, key, PropertyFlags::data(true, false, true), text);
    cx.heap.roots().truncate(mark);
    result
}

/// The header the error `object` was made with, if it has one.
pub(crate) fn captured_header(heap: &Heap, realm: &Realm, object: ObjectId) -> Option<StringId> {
    let (slot, _) = heap.lookup_own(object, PropertyKey::symbol(realm.error_header))?;
    heap.get_slot(object, slot).as_string()
}

/// `header`, then the lines of `trace` below it.
pub(crate) fn joined_stack(header: Vec<u16>, trace: impl Iterator<Item = u16>) -> Vec<u16> {
    let mut text = header;
    let mut trace = trace.peekable();
    if !text.is_empty() && trace.peek().is_some() {
        text.push(u16::from(b'\n'));
    }
    text.extend(trace);
    text
}

/// Cuts the line `header` off the start of the `stack` text `units`.
pub(crate) fn strip_header(units: &mut Vec<u16>, header: impl Iterator<Item = u16>) {
    let header: Vec<u16> = header.collect();
    if header.is_empty() || !units.starts_with(&header) {
        return;
    }
    match units.get(header.len()) {
        None => units.clear(),
        Some(&0x0a) => drop(units.drain(..=header.len())),
        Some(_) => {}
    }
}

/// The backtrace text the error `object` was made with, if it has one.
pub(crate) fn captured_stack(heap: &Heap, realm: &Realm, object: ObjectId) -> Option<StringId> {
    let (slot, _) = heap.lookup_own(object, PropertyKey::symbol(realm.error_stack))?;
    heap.get_slot(object, slot).as_string()
}

/// `text` as a value, unrooted.
pub(crate) fn trace_string(cx: &mut Cx<'_>, text: &str) -> Result<Value, HeapError> {
    // Startup preallocates the OOM error without a running frame. Reuse
    // the realm's empty atom so image keys can extend the pinned prefix.
    let text = if text.is_empty() {
        cx.realm.names.empty
    } else {
        cx.heap.alloc_string(text)?
    };
    Ok(Value::string(text))
}

/// `Error.stackTraceLimit`, read without running code: only a data property
/// holding a number counts.
fn stack_trace_limit(cx: &Cx<'_>) -> usize {
    let constructor = cx.realm.intrinsic(Intrinsic::ErrorConstructor);
    let key = Names::key(cx.realm.names.stack_trace_limit);
    let limit = cx
        .heap
        .lookup_own(constructor, key)
        .filter(|(_, flags)| !flags.has(PropertyFlags::ACCESSOR))
        .and_then(|(slot, _)| {
            let value = cx.heap.get_slot(constructor, slot);
            value.as_f64()
        });
    match limit {
        // A negative or NaN limit converts to zero.
        Some(limit) => limit.min(STACK_TRACE_CAP) as usize,
        None => STACK_TRACE_LIMIT,
    }
}

/// A backtrace's text, and the frames of it that [`place_frame`] still has
/// to position: per frame, its depth and its line.
pub(crate) struct Backtrace {
    pub text: String,
    unpositioned: Vec<(u32, u32)>,
}

/// The lines of the running frames. With `below` (`captureStackTrace`'s
/// `constructorOpt`), they start at the caller of its innermost activation,
/// and there are none if it is not running.
pub(crate) fn backtrace(
    cx: &mut Cx<'_>,
    skip_native: bool,
    location: Option<Location<'_>>,
    omit: usize,
    below: Option<ObjectId>,
) -> Backtrace {
    // Room for a few frames without growing.
    let mut text = String::with_capacity(256);
    let embedder = cx.host.embedder.clone();
    let shown = |file: &str| embedder.as_ref().and_then(|host| host.shown_file(file));
    if let Some(Location { file, line, column }) = location {
        let _ = match shown(file) {
            Some(ShownFile { name, position }) if !position => writeln!(text, "    at {name}"),
            shown => {
                let file = shown.as_ref().map_or(file, |shown| &shown.name);
                writeln!(text, "    at {file}:{line}:{column}")
            }
        };
    }
    let limit = stack_trace_limit(cx);
    let mut cut = below;
    let vm = &cx.heap.vm;
    let len = vm.frames.len();
    let top = len.saturating_sub(omit);
    let mut line_index = u32::from(location.is_some());
    // The first line past the limit, the location line apart.
    let end = line_index.saturating_add(limit as u32);
    let mut sites = vm.natives.iter().rev().peekable();
    while sites.next_if(|site| site.depth as usize > top).is_some() {}
    let mut unpositioned = Vec::new();
    for index in (0..top).rev() {
        if line_index >= end {
            break;
        }
        let frame = &vm.frames[index];
        let unit = cx.unit(frame.unit);
        // The natives this frame called and which are still running (one
        // the loop called, then those it called from Rust): their lines,
        // innermost first, then this frame at the loop's call.
        let mut site_pc = None;
        let mut matched = false;
        while let Some(site) = sites.next_if(|site| site.depth as usize == index + 1) {
            // A site with no callee only places the frame (an async
            // function's body entered from its call, a direct `eval`).
            if let Some(callee) = site.callee.as_object()
                && !(skip_native && index + 1 == len && !matched)
            {
                if let Some(below) = cut {
                    if callee == below {
                        cut = None;
                    }
                } else if line_index < end {
                    native_line(&mut text, &native_name(cx, callee));
                    line_index += 1;
                }
            }
            matched = true;
            site_pc = site.instruction(&unit);
        }
        if let Some(below) = cut {
            if frame.function == below {
                cut = None;
            }
            continue;
        }
        if line_index >= end {
            break;
        }
        // A native's site, else where the frame above was entered from: its
        // call, or the instruction whose slow path ran it from Rust.
        let pc = site_pc.or_else(|| {
            let above = vm.frames.get(index + 1)?;
            super::interp::resume_pc(&unit, above.return_pc).map(|pc| pc - 1)
        });
        let file = unit.filename();
        let shown = file.and_then(shown);
        let hidden = shown.as_ref().is_some_and(|shown| !shown.position);
        let file = shown.as_ref().map_or(file, |shown| Some(&shown.name));
        if pc.is_none() && !hidden {
            unpositioned.push((index as u32 + 1, line_index));
        }
        line_index += 1;
        // QuickJS reads the running function's `name` (`get_prop_string`);
        // its bytecode functions all have one, which a script function here
        // lacks: the unit's name stands in.
        let key = Names::key(cx.realm.names.name);
        let name =
            if cx.heap.lookup_own(frame.function, key).is_none() && !unit.debug_name.is_empty() {
                Cow::Borrowed(&*unit.debug_name)
            } else {
                Cow::Owned(native_name(cx, frame.function))
            };
        // A unit compiled without debug information (`-s`) has no file, and
        // QuickJS's line then stops at the name. Built by hand: formatting
        // machinery is most of what an error costs otherwise.
        text.push_str("    at ");
        text.push_str(if name.is_empty() {
            "<anonymous>"
        } else {
            &name
        });
        if let Some(file) = file {
            text.push_str(" (");
            text.push_str(file);
            if let Some((line, column)) = pc.filter(|_| !hidden).and_then(|pc| unit.position(pc)) {
                text.push(':');
                push_number(&mut text, line);
                text.push(':');
                push_number(&mut text, column);
            }
            text.push(')');
        }
        text.push('\n');
        // Entered through a rewritten `call` or `apply`: the native QuickJS ran
        // between this frame and its caller.
        if frame.flags & frame_flags::VIA_CALL != 0 && line_index < end {
            native_line(&mut text, "call");
            line_index += 1;
        } else if frame.flags & frame_flags::VIA_APPLY != 0 && line_index < end {
            native_line(&mut text, "apply");
            line_index += 1;
        } else if frame.flags & frame_flags::VIA_CHAIN != 0 {
            let vias = vm
                .via
                .frames
                .iter()
                .rev()
                .filter(|(at, _)| *at as usize == index);
            for &(_, via) in vias {
                if line_index >= end {
                    break;
                }
                let name = via
                    .as_object()
                    .map(|via| native_name(cx, via))
                    .unwrap_or_default();
                // QuickJS prints a nameless one as is here.
                text.push_str("    at ");
                text.push_str(&name);
                text.push_str(" (native)\n");
                line_index += 1;
            }
        }
    }
    Backtrace { text, unpositioned }
}

/// `    at name (native)`.
fn native_line(text: &mut String, name: &str) {
    text.push_str("    at ");
    text.push_str(if name.is_empty() { "<anonymous>" } else { name });
    text.push_str(" (native)\n");
}

/// `number` in decimal.
fn push_number(text: &mut String, mut number: u32) {
    let mut digits = [0; 10];
    let mut start = digits.len();
    loop {
        start -= 1;
        digits[start] = b'0' + (number % 10) as u8;
        number /= 10;
        if number == 0 {
            break;
        }
    }
    text.extend(digits[start..].iter().map(|&digit| char::from(digit)));
}

/// A function's `name` for its backtrace line, as QuickJS's
/// `get_prop_string` reads it: an own data property, else the prototype's
/// (one level); empty unless a string.
fn native_name(cx: &Cx<'_>, function: ObjectId) -> String {
    let key = Names::key(cx.realm.names.name);
    let read = |object: ObjectId| {
        cx.heap.lookup_own(object, key).map(|(slot, flags)| {
            if flags.has(PropertyFlags::ACCESSOR) {
                String::new()
            } else {
                // A rope (`JS_TAG_STRING_ROPE`) reads as absent.
                let names = &cx.realm.names;
                super::property::peek_data(cx.heap, cx.units(), names, object, key, (slot, flags))
                    .as_string()
                    .filter(|id| cx.heap.strings.get(id.0).flat().is_some())
                    .map(|id| cx.heap.string_text(id))
                    .unwrap_or_default()
            }
        })
    };
    read(function)
        .or_else(|| cx.heap.prototype_of(function).and_then(read))
        .unwrap_or_default()
}

/// Where the throw of `thrown` passes through the frame at the top of the
/// stack, at the instruction before `next` of `unit`: places that frame's backtrace line
/// if [`add_stack`] could not.
#[cold]
#[inline(never)]
pub(crate) fn place_frame(
    cx: &mut Cx<'_>,
    thrown: Value,
    unit: &crate::bytecode::CodeUnit,
    next: u32,
) {
    let depth = cx.heap.vm.frames.len() as u32;
    let Some((error, entries)) = &mut cx.heap.vm.unpositioned else {
        return;
    };
    if thrown.as_object() != Some(*error) {
        return;
    }
    let error = *error;
    let Some(entry) = entries.iter().position(|&(frame, _)| frame == depth) else {
        return;
    };
    let (_, line) = entries.swap_remove(entry);
    locate_line(cx, error, unit, next - 1, line as usize);
}

/// Puts the line and column of instruction `pc` of `unit` into line `index`
/// of `error`'s backtrace (`    at name (file)` becomes
/// `    at name (file:line:column)`).
fn locate_line(
    cx: &mut Cx<'_>,
    error: ObjectId,
    unit: &crate::bytecode::CodeUnit,
    pc: u32,
    index: usize,
) {
    let Some((line, column)) = unit.position(pc) else {
        return;
    };
    let key = PropertyKey::symbol(cx.realm.error_stack);
    let Some((slot, _)) = cx.heap.lookup_own(error, key) else {
        return;
    };
    let Some(id) = cx.heap.get_slot(error, slot).as_string() else {
        return;
    };
    let text = cx.heap.string_text(id);
    let mut lines: Vec<String> = text.split('\n').map(str::to_owned).collect();
    let Some(target) = lines.get_mut(index) else {
        return;
    };
    let Some(head) = target.strip_suffix(')') else {
        return;
    };
    // A line with a position ends in two numbers; a file name can have colons of its own.
    let mut parts = head.rsplit(':');
    let mut number = || {
        parts
            .next()
            .is_some_and(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
    };
    if head.ends_with("native") || (number() && number()) {
        return;
    }
    *target = format!("{head}:{line}:{column})");
    let located = lines.join("\n");
    let mark = cx.heap.roots().mark();
    cx.heap.roots().push(Value::object(error));
    if let Ok(located) = cx.heap.alloc_string(&located) {
        cx.heap.set_slot(error, slot, Value::string(located));
    }
    cx.heap.roots().truncate(mark);
}

/// The thrown value for an allocation failure.
#[inline(never)]
pub(crate) fn out_of_memory(cx: &Cx<'_>) -> Throw {
    oom(cx.realm)
}

/// [`out_of_memory`] with only the realm borrowed.
pub(crate) fn oom(realm: &Realm) -> Throw {
    Throw(Value::object(realm.intrinsic(Intrinsic::OutOfMemoryError)))
}

#[inline(never)]
pub(crate) fn heap_error(cx: &Cx<'_>, _: HeapError) -> Throw {
    out_of_memory(cx)
}

/// A new `kind` error with `message`, formatted as QuickJS's
/// `JS_ThrowError2` buffer leaves it ([`buffered_message`]).
#[inline(never)]
pub(crate) fn throw(cx: &mut Cx<'_>, kind: ErrorKind, message: &str) -> Throw {
    if wording::browser(cx)
        && let Some(message) = wording::translate(cx, kind, message)
    {
        return throw_text(cx, kind, &message);
    }
    let units: Vec<u16> = message.encode_utf16().collect();
    throw_buffered(cx, kind, &units)
}

/// A new `kind` error with `message` as it is.
#[cold]
#[inline(never)]
fn throw_text(cx: &mut Cx<'_>, kind: ErrorKind, message: &str) -> Throw {
    let result = cx
        .heap
        .alloc_string(message)
        .and_then(|text| new_error(cx, kind, Value::string(text)));
    match result {
        Ok(error) => Throw(error),
        Err(_) => out_of_memory(cx),
    }
}

/// A TypeError with QuickJS's `message`, or on a page with what `browser`
/// makes of the values it is about.
#[cold]
#[inline(never)]
pub(crate) fn worded(
    cx: &mut Cx<'_>,
    message: &str,
    browser: impl FnOnce(&Cx<'_>) -> String,
) -> Throw {
    worded_kind(cx, ErrorKind::Type, message, browser)
}

/// [`worded`] of another kind of error.
#[cold]
#[inline(never)]
pub(crate) fn worded_kind(
    cx: &mut Cx<'_>,
    kind: ErrorKind,
    message: &str,
    browser: impl FnOnce(&Cx<'_>) -> String,
) -> Throw {
    if wording::browser(cx) {
        let message = browser(cx);
        return throw_text(cx, kind, &message);
    }
    throw(cx, kind, message)
}

/// `value`, which a native function was given to call, is not callable.
#[cold]
#[inline(never)]
pub(crate) fn not_callable(cx: &mut Cx<'_>, value: Value) -> Throw {
    worded(cx, "not a function", |cx| {
        format!("{} is not a function", wording::typed(cx, value))
    })
}

/// `value`, which a native function was given to iterate, has no iterator.
#[cold]
#[inline(never)]
pub(crate) fn not_iterable(cx: &mut Cx<'_>, value: Value) -> Throw {
    if !wording::browser(cx) && (value.is_null() || value.is_undefined()) {
        return not_iterable_nullish(cx, value);
    }
    worded(cx, "value is not iterable", |cx| {
        format!(
            "{} is not iterable (cannot read property Symbol(Symbol.iterator))",
            wording::typed(cx, value)
        )
    })
}

/// The result of an iterator's `next` is not an object.
#[cold]
#[inline(never)]
pub(crate) fn bad_iterator_result(cx: &mut Cx<'_>, message: &str, value: Value) -> Throw {
    worded(cx, message, |cx| {
        format!(
            "Iterator result {} is not an object",
            wording::shown(cx, value)
        )
    })
}

/// What `Map`, `WeakMap` or `Object.fromEntries` was given as an entry.
#[cold]
#[inline(never)]
pub(crate) fn bad_entry(cx: &mut Cx<'_>, value: Value) -> Throw {
    worded(cx, "not an object", |cx| {
        format!(
            "Iterator value {} is not an entry object",
            wording::shown(cx, value)
        )
    })
}

/// A prototype that is neither an object nor `null`.
#[cold]
#[inline(never)]
pub(crate) fn bad_prototype(cx: &mut Cx<'_>, message: &str, value: Value) -> Throw {
    worded(cx, message, |cx| {
        format!(
            "Object prototype may only be an Object or null: {}",
            wording::shown(cx, value)
        )
    })
}

/// A comparator for `sort` that is neither a function nor `undefined`.
#[cold]
#[inline(never)]
pub(crate) fn bad_comparator(cx: &mut Cx<'_>, value: Value) -> Throw {
    worded(cx, "not a function", |cx| {
        format!(
            "The comparison function must be either a function or undefined: {}",
            wording::shown(cx, value)
        )
    })
}

/// `call` or `apply` of a value that is not a function.
#[cold]
#[inline(never)]
pub(crate) fn bad_apply(cx: &mut Cx<'_>, value: Value) -> Throw {
    worded(cx, "not a function", |cx| {
        let kind = wording::typed(cx, value);
        let kind = kind.split(' ').next().unwrap_or_default();
        let article = if kind.starts_with(['o', 'u']) {
            "an"
        } else {
            "a"
        };
        format!(
            "Function.prototype.{} was called on {}, which is {article} {kind} and not a function",
            wording::native_name(cx),
            wording::shown(cx, value)
        )
    })
}

/// `key in value` of a value that is not an object.
#[cold]
#[inline(never)]
pub(crate) fn bad_in(cx: &mut Cx<'_>, key: Value, value: Value) -> Throw {
    worded(cx, "invalid 'in' operand", |cx| {
        format!(
            "Cannot use 'in' operator to search for '{}' in {}",
            wording::shown(cx, key),
            wording::shown(cx, value)
        )
    })
}

/// `instanceof` a function whose `prototype` is not an object.
#[cold]
#[inline(never)]
pub(crate) fn bad_instance_prototype(cx: &mut Cx<'_>, value: Value) -> Throw {
    worded(cx, "operand 'prototype' property is not an object", |cx| {
        format!(
            "Function has non-object prototype '{}' in instanceof check",
            wording::shown(cx, value)
        )
    })
}

/// A property that cannot be written, on `receiver`.
#[cold]
#[inline(never)]
pub(crate) fn read_only(cx: &mut Cx<'_>, key: PropertyKey, receiver: Value) -> Throw {
    if !wording::browser(cx) {
        let message = atom_message(cx.heap, "'", key, "' is read-only");
        return throw_units(cx, ErrorKind::Type, &message);
    }
    worded(cx, "", |cx| {
        let kind = wording::typed(cx, receiver);
        format!(
            "Cannot assign to read only property '{}' of {} '{}'",
            super::property::key_text(cx.heap, key),
            kind.split(' ').next().unwrap_or_default(),
            wording::shown(cx, receiver)
        )
    })
}

/// A property that cannot be added, as its object takes no more.
#[cold]
#[inline(never)]
pub(crate) fn not_extensible(cx: &mut Cx<'_>, key: PropertyKey, doing: &str) -> Throw {
    worded(cx, "object is not extensible", |cx| {
        format!(
            "Cannot {doing} property {}, object is not extensible",
            super::property::key_text(cx.heap, key)
        )
    })
}

/// A native of `owner` got something else than an object to work on.
#[cold]
#[inline(never)]
pub(crate) fn non_object(cx: &mut Cx<'_>, owner: &str) -> Throw {
    worded(cx, "not an object", |cx| {
        format!("{owner}.{} called on non-object", wording::native_name(cx))
    })
}

/// QuickJS's `JS_ThrowError2` message: the formatted text through a
/// 256-byte `vsnprintf` buffer (255 bytes of its WTF-8, cut at a NUL), read
/// back by `JS_NewString`, which turns a sequence the cut split into one
/// U+FFFD.
pub(crate) fn buffered_message(units: &[u16]) -> Vec<u16> {
    const BUFFER: usize = 255;
    let mut out = Vec::with_capacity(units.len().min(BUFFER));
    let mut used = 0;
    let mut index = 0;
    while index < units.len() {
        let unit = units[index];
        if unit == 0 {
            break;
        }
        let pair = (0xd800..0xdc00).contains(&unit)
            && units
                .get(index + 1)
                .is_some_and(|next| (0xdc00..0xe000).contains(next));
        let (bytes, count) = match unit {
            _ if pair => (4, 2),
            0..0x80 => (1, 1),
            0x80..0x800 => (2, 1),
            _ => (3, 1),
        };
        if used + bytes > BUFFER {
            if used < BUFFER {
                out.push(0xfffd);
            }
            break;
        }
        out.extend_from_slice(&units[index..index + count]);
        used += bytes;
        index += count;
    }
    out
}

/// [`throw`] of a message given as UTF-16 units (a name with a lone
/// surrogate keeps it).
#[inline(never)]
pub(crate) fn throw_units(cx: &mut Cx<'_>, kind: ErrorKind, units: &[u16]) -> Throw {
    if wording::browser(cx)
        && let Some(message) = wording::translate(cx, kind, &String::from_utf16_lossy(units))
    {
        return throw_text(cx, kind, &message);
    }
    throw_buffered(cx, kind, units)
}

fn throw_buffered(cx: &mut Cx<'_>, kind: ErrorKind, units: &[u16]) -> Throw {
    let units = buffered_message(units);
    let result = cx
        .heap
        .alloc_string_units(&units)
        .and_then(|text| new_error(cx, kind, Value::string(text)));
    match result {
        Ok(error) => Throw(error),
        Err(_) => out_of_memory(cx),
    }
}

/// A new `kind` error with `message` thrown by a script's declaration
/// prologue: its backtrace leaves the script's own frame out, as QuickJS
/// checks the declarations before it runs the script.
#[cold]
#[inline(never)]
pub(crate) fn throw_prologue(cx: &mut Cx<'_>, kind: ErrorKind, message: &str) -> Throw {
    let translated = wording::browser(cx)
        .then(|| wording::translate(cx, kind, message))
        .flatten();
    let message = translated.as_deref().unwrap_or(message);
    let result = cx
        .heap
        .alloc_string(message)
        .and_then(|text| new_error_at(cx, kind, Value::string(text), None, 1));
    match result {
        Ok(error) => Throw(error),
        Err(_) => out_of_memory(cx),
    }
}

/// A new `kind` error with `message` located at `line` and `column` of
/// `file` (a module's source that no frame runs): its `stack` is the
/// location alone.
#[inline(never)]
pub(crate) fn throw_at(
    cx: &mut Cx<'_>,
    kind: ErrorKind,
    message: &str,
    file: &str,
    line: u32,
    column: u32,
) -> Throw {
    located(cx, kind, message, Location { file, line, column }, false)
}

/// A new `kind` error located at `file:line:column` (where a compile
/// error is), the running frames' backtrace after the location.
#[inline(never)]
pub(crate) fn throw_located(
    cx: &mut Cx<'_>,
    kind: ErrorKind,
    message: &str,
    file: &str,
    line: u32,
    column: u32,
) -> Throw {
    located(cx, kind, message, Location { file, line, column }, true)
}

fn located(
    cx: &mut Cx<'_>,
    kind: ErrorKind,
    message: &str,
    location: Location<'_>,
    frames: bool,
) -> Throw {
    let translated = wording::browser(cx)
        .then(|| wording::translate(cx, kind, message))
        .flatten();
    let message = translated.as_deref().unwrap_or(message);
    let result = cx.heap.alloc_string(message).and_then(|text| {
        let omit = if frames { 0 } else { usize::MAX };
        new_error_at(cx, kind, Value::string(text), Some(location), omit)
    });
    match result {
        Ok(error) => Throw(error),
        Err(_) => out_of_memory(cx),
    }
}

#[inline(never)]
pub(crate) fn type_error(cx: &mut Cx<'_>, message: &str) -> Throw {
    throw(cx, ErrorKind::Type, message)
}

#[inline(never)]
pub(crate) fn range_error(cx: &mut Cx<'_>, message: &str) -> Throw {
    throw(cx, ErrorKind::Range, message)
}

#[cold]
#[inline(never)]
pub(crate) fn reference_error(cx: &mut Cx<'_>, message: &str) -> Throw {
    throw(cx, ErrorKind::Reference, message)
}

#[inline(never)]
pub(crate) fn stack_overflow(cx: &mut Cx<'_>) -> Throw {
    if cx.host.embedder.is_some() {
        // What pages expect of a browser.
        return throw(cx, ErrorKind::Range, "Maximum call stack size exceeded");
    }
    throw(cx, ErrorKind::Internal, "stack overflow")
}

/// The poll the loop runs when its countdown reaches zero: the embedder's
/// flag, then its hook. An interrupt sets `vm.interrupted`, which makes the
/// throw uncatchable, and polls again at every later back-edge and call so
/// any JavaScript a native runs on the way out stops too.
#[cold]
#[inline(never)]
pub(crate) fn poll_interrupts(cx: &mut Cx<'_>) -> Result<(), Throw> {
    let interrupt = cx.heap.vm.interrupted
        || cx
            .host
            .interrupt
            .load(core::sync::atomic::Ordering::Relaxed)
        || cx.host.hooks.interrupt();
    if !interrupt {
        cx.heap.vm.poll = super::INTERRUPT_INTERVAL;
        return Ok(());
    }
    cx.heap.vm.interrupted = true;
    cx.heap.vm.poll = 1;
    Err(throw(cx, ErrorKind::Internal, "interrupted"))
}

/// Steps of a native's loop counted against the same countdown as the loop's
/// back-edges and calls, so a long native stops at the embedder's interrupt.
#[inline]
pub(crate) fn tick(cx: &mut Cx<'_>) -> Result<(), Throw> {
    let poll = &mut cx.heap.vm.poll;
    *poll -= 1;
    if *poll == 0 {
        poll_interrupts(cx)?;
    }
    Ok(())
}

/// [`tick`] for `steps` at once, for a bulk operation done in chunks.
#[inline]
pub(crate) fn tick_n(cx: &mut Cx<'_>, steps: usize) -> Result<(), Throw> {
    let steps = u32::try_from(steps).unwrap_or(u32::MAX);
    if cx.heap.vm.poll > steps {
        cx.heap.vm.poll -= steps;
        return Ok(());
    }
    poll_interrupts(cx)
}

/// An interrupt a matcher saw through [`interrupt_requested`].
#[cold]
#[inline(never)]
pub(crate) fn interrupted(cx: &mut Cx<'_>) -> Throw {
    cx.heap.vm.interrupted = true;
    cx.heap.vm.poll = 1;
    throw(cx, ErrorKind::Internal, "interrupted")
}

/// The longest temporary a script may make a native hold without asking the
/// heap cap.
const SCRATCH_FREE: usize = 64 << 10;

/// Admits `bytes` of a native's temporary storage against the heap cap (it
/// is not charged while held). `keep` survives the collection this may run.
pub(crate) fn scratch(cx: &mut Cx<'_>, bytes: usize, keep: &[Value]) -> Result<(), Throw> {
    if bytes <= SCRATCH_FREE {
        return Ok(());
    }
    cx.heap
        .admit(bytes, keep)
        .map_err(|error| heap_error(cx, error))
}

/// Room for `more` entries of a temporary vector a script sizes, admitted by
/// [`scratch`]; an allocator refusal is the same out-of-memory error.
#[inline]
pub(crate) fn reserve<T>(
    cx: &mut Cx<'_>,
    vector: &mut Vec<T>,
    more: usize,
    keep: &[Value],
) -> Result<(), Throw> {
    if vector.capacity() - vector.len() >= more {
        return Ok(());
    }
    grow(cx, vector, more, keep)
}

#[cold]
#[inline(never)]
fn grow<T>(cx: &mut Cx<'_>, vector: &mut Vec<T>, more: usize, keep: &[Value]) -> Result<(), Throw> {
    let needed = vector.len().saturating_add(more);
    let target = needed.max(vector.capacity().saturating_mul(2)).max(8);
    scratch(cx, target.saturating_mul(size_of::<T>()), keep)?;
    vector
        .try_reserve_exact(target - vector.len())
        .map_err(|_| out_of_memory(cx))
}

/// Whether a throw may be caught or turned into a completion (a rejection,
/// a reported job result): not while an interrupt unwinds.
#[inline]
pub(crate) fn catchable(cx: &Cx<'_>) -> bool {
    !cx.heap.vm.interrupted
}

/// QuickJS's `JS_ThrowTypeErrorNotAConstructor`: a callable `value` whose
/// `name` (an own string data property, else its prototype's) reads without
/// running code is named, `" is not a constructor"` for an empty name.
#[cold]
#[inline(never)]
pub(crate) fn not_a_constructor(cx: &mut Cx<'_>, value: Value) -> Throw {
    if wording::browser(cx) {
        return worded(cx, "", |cx| {
            format!("{} is not a constructor", wording::shown(cx, value))
        });
    }
    match function_name_units(cx, value) {
        Some(mut name) => {
            name.extend(" is not a constructor".encode_utf16());
            throw_units(cx, ErrorKind::Type, &name)
        }
        None => type_error(cx, "not a constructor"),
    }
}

/// QuickJS's `JS_AtomGetStr` into its 64-byte buffer, as a `%s` of a key
/// prints: an ASCII name whole (to a NUL), any other a unit at a time
/// (UTF-8, a surrogate on its own) while 58 bytes are used at most, and
/// an index in decimal.
pub(crate) fn atom_units(heap: &crate::Heap, key: crate::PropertyKey) -> Vec<u16> {
    let units: Vec<u16> = match key.kind() {
        crate::KeyKind::String(id) => heap.string(id).repr().units().collect(),
        _ => {
            return super::property::atom_text(heap, key)
                .encode_utf16()
                .collect();
        }
    };
    let mut out = Vec::new();
    if units.iter().all(|&unit| unit < 0x80) {
        out = units;
    } else {
        const LIMIT: usize = 64 - 6;
        let mut used = 0;
        for &unit in &units {
            if used >= LIMIT {
                break;
            }
            used += match unit {
                0..0x80 => 1,
                0x80..0x800 => 2,
                _ => 3,
            };
            out.push(unit);
        }
    }
    // `%s` stops at a NUL.
    if let Some(end) = out.iter().position(|&unit| unit == 0) {
        out.truncate(end);
    }
    out
}

/// `{before}{key}{after}` with the key as [`atom_units`] prints it.
pub(crate) fn atom_message(
    heap: &crate::Heap,
    before: &str,
    key: crate::PropertyKey,
    after: &str,
) -> Vec<u16> {
    let mut units: Vec<u16> = before.encode_utf16().collect();
    units.extend(atom_units(heap, key));
    units.extend(after.encode_utf16());
    units
}

/// `new` of a native that only is a function, as it says itself.
#[cold]
#[inline(never)]
pub(crate) fn native_not_a_constructor(cx: &mut Cx<'_>, value: Value) -> Throw {
    if wording::browser(cx) {
        return worded(cx, "", |cx| {
            format!("{} is not a constructor", wording::native_name(cx))
        });
    }
    not_a_constructor(cx, value)
}

/// QuickJS's `JS_CallConstructor` failure on `value`: a non-object is
/// `not a function`, an object [`not_a_constructor`].
#[cold]
#[inline(never)]
pub(crate) fn construct_error(cx: &mut Cx<'_>, value: Value) -> Throw {
    if value.as_object().is_none() && !wording::browser(cx) {
        return type_error(cx, "not a function");
    }
    not_a_constructor(cx, value)
}

/// QuickJS's `get_prop_string(func, "name")` on a callable `value`, cut at
/// the first NUL as `%s` prints it.
fn function_name_units(cx: &Cx<'_>, value: Value) -> Option<Vec<u16>> {
    let object = value.as_object()?;
    let heap = &cx.heap;
    if !heap
        .header(object)
        .has(crate::heap::object::flags::CALLABLE)
        || heap.object_kind(object) == crate::heap::object::ObjectKind::Proxy
    {
        return None;
    }
    let key = Names::key(cx.realm.names.name);
    let read = |object: ObjectId| -> Option<Option<Vec<u16>>> {
        let (slot, flags) = heap.lookup_own(object, key)?;
        if flags.has(PropertyFlags::ACCESSOR) {
            return Some(None);
        }
        // `get_prop_string` takes only `JS_TAG_STRING`: a rope reads as
        // absent.
        let names = &cx.realm.names;
        Some(
            super::property::peek_data(heap, cx.units(), names, object, key, (slot, flags))
                .as_string()
                .filter(|id| heap.strings.get(id.0).flat().is_some())
                .map(|id| heap.string(id).repr().units().collect()),
        )
    };
    let units = match read(object) {
        Some(found) => found,
        None => heap.prototype_of(object).and_then(read).flatten(),
    }?;
    let end = units
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(units.len());
    Some(units[..end].to_vec())
}

/// `"{class} object expected"`, QuickJS's `JS_ThrowTypeErrorInvalidClass`.
#[cold]
#[inline(never)]
pub(crate) fn object_expected(cx: &mut Cx<'_>, class: &str, receiver: Value) -> Throw {
    worded(cx, &format!("{class} object expected"), |cx| {
        format!(
            "Method {class}.prototype.{} called on incompatible receiver {}",
            wording::native_name(cx),
            wording::shown(cx, receiver)
        )
    })
}

/// InternalError `string too long`, QuickJS's string-building overflow.
#[cold]
#[inline(never)]
pub(crate) fn string_too_long(cx: &mut Cx<'_>) -> Throw {
    if cx.host.embedder.is_some() {
        return throw(cx, ErrorKind::Range, "Invalid string length");
    }
    throw(cx, ErrorKind::Internal, "string too long")
}

/// QuickJS's `JS_GetIterator` on `null` or `undefined`: the `@@iterator`
/// read fails.
#[cold]
#[inline(never)]
pub(crate) fn not_iterable_nullish(cx: &mut Cx<'_>, value: Value) -> Throw {
    if wording::browser(cx) {
        return not_iterable(cx, value);
    }
    let base = if value.is_null() { "null" } else { "undefined" };
    type_error(
        cx,
        &format!("cannot read property 'Symbol.iterator' of {base}"),
    )
}
