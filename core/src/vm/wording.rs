//! Error messages worded as browsers word them.
//!
//! The engine's own messages are QuickJS's, which its tests compare. A page
//! expects those of the engine most scripts are written against: some match
//! on them, and whoever reads an error report knows them. So with an
//! embedder installed a message is translated here when it is thrown, or
//! made here when it shows a value or a name QuickJS's does not.

use alloc::{
    format,
    string::{String, ToString},
};

use super::{Cx, ops, property};
use crate::{
    ErrorKind, ObjectId, ObjectKind, PropertyKey,
    builtins::Native,
    bytecode::{Insn, Opcode},
    runtime::{Names, WellKnown},
    value::{Kind, Value},
};

/// The most bytes of a text to look at on either side of a place.
const NEAR: usize = 1024;

/// The most bytes of one value to show.
const SHOWN: usize = 1024;

/// Whether messages are worded for a page.
#[inline]
pub(crate) fn browser(cx: &Cx<'_>) -> bool {
    cx.host.embedder.is_some()
}

/// `value` in a message, without running any JavaScript: `5`, `abc`,
/// `#<Object>`, `[object Array]`, a function's source text.
pub(crate) fn shown(cx: &Cx<'_>, value: Value) -> String {
    let mut text = match value.kind() {
        Kind::Undefined | Kind::Empty => "undefined".into(),
        Kind::Null => "null".into(),
        Kind::Bool => (if value == Value::TRUE {
            "true"
        } else {
            "false"
        })
        .into(),
        Kind::Int32 | Kind::Number => super::number::to_string(value.as_f64().unwrap_or(0.0)),
        Kind::String => value
            .as_string()
            .map_or_else(String::new, |id| cx.heap.string_text(id)),
        Kind::Symbol => value.as_symbol().map_or_else(String::new, |id| {
            property::key_text(cx.heap, PropertyKey::symbol(id))
        }),
        Kind::BigInt => ops::big(cx.heap, value).to_string_radix10(),
        Kind::Object => value
            .as_object()
            .map_or_else(String::new, |object| object_shown(cx, object)),
    };
    if text.len() > SHOWN {
        text.truncate(text.floor_char_boundary(SHOWN));
        text.push_str("...");
    }
    text
}

fn object_shown(cx: &Cx<'_>, object: ObjectId) -> String {
    let heap = &*cx.heap;
    if ops::is_callable(heap, Value::object(object)) {
        return match super::compile::function_source(cx, object) {
            Some(units) => String::from_utf16_lossy(&units),
            None => {
                let name = data_text(cx, object, Names::key(cx.realm.names.name));
                format!(
                    "function {}() {{ [native code] }}",
                    name.unwrap_or_default()
                )
            }
        };
    }
    if heap.object_kind(object) == ObjectKind::Proxy {
        return "#<Object>".into();
    }
    let method = data(cx, object, Names::key(cx.realm.names.to_string));
    if is_native(cx, method, Native::ErrorToString) {
        let names = &cx.realm.names;
        let name = data_text(cx, object, Names::key(names.name)).unwrap_or_else(|| "Error".into());
        return match data_text(cx, object, Names::key(names.message)) {
            Some(message) if !message.is_empty() => format!("{name}: {message}"),
            _ => name,
        };
    }
    if is_native(cx, method, Native::ObjectToString)
        && let Some(name) = constructor_name(cx, object)
    {
        return format!("#<{name}>");
    }
    let tag = data_text(cx, object, WellKnown::key(cx.realm.symbols.to_string_tag));
    let tag = tag.unwrap_or_else(|| match heap.object_kind(object) {
        ObjectKind::Array => "Array".into(),
        ObjectKind::Date => "Date".into(),
        ObjectKind::RegExp => "RegExp".into(),
        ObjectKind::StringWrapper => "String".into(),
        ObjectKind::NumberWrapper => "Number".into(),
        ObjectKind::BooleanWrapper => "Boolean".into(),
        ObjectKind::TypedArray => {
            constructor_name(cx, object).unwrap_or_else(|| "TypedArray".into())
        }
        _ => "Object".into(),
    });
    format!("[object {tag}]")
}

/// The data property `key` of `object` or a prototype, or `undefined`.
fn data(cx: &Cx<'_>, object: ObjectId, key: PropertyKey) -> Value {
    let heap = &*cx.heap;
    let names = &cx.realm.names;
    let mut current = Some(object);
    while let Some(holder) = current {
        if heap.object_kind(holder) == ObjectKind::Proxy {
            break;
        }
        if let Some((slot, flags)) = heap.lookup_own(holder, key) {
            if flags.has(crate::PropertyFlags::ACCESSOR) {
                break;
            }
            return property::peek_data(heap, cx.units(), names, holder, key, (slot, flags));
        }
        current = heap.prototype_of(holder);
    }
    Value::UNDEFINED
}

fn data_text(cx: &Cx<'_>, object: ObjectId, key: PropertyKey) -> Option<String> {
    data(cx, object, key)
        .as_string()
        .map(|id| cx.heap.string_text(id))
}

/// The name of the constructor `object` names as its own, if it has one.
pub(crate) fn constructor_name(cx: &Cx<'_>, object: ObjectId) -> Option<String> {
    let constructor = data(cx, object, Names::key(cx.realm.names.constructor)).as_object()?;
    if !ops::is_callable(cx.heap, Value::object(constructor)) {
        return None;
    }
    data_text(cx, constructor, Names::key(cx.realm.names.name)).filter(|name| !name.is_empty())
}

/// The own or inherited `name` of a function.
pub(crate) fn name_of(cx: &Cx<'_>, function: ObjectId) -> Option<String> {
    data_text(cx, function, Names::key(cx.realm.names.name))
}

fn is_native(cx: &Cx<'_>, value: Value, native: Native) -> bool {
    value.as_object().is_some_and(|object| {
        cx.heap.object_kind(object) == ObjectKind::Function
            && cx.heap.is_current_native(object, native.index())
    })
}

/// `value` with its type, for a value that has no name in the script:
/// `number 5`, `string "abc"`, `object null`, `undefined`.
pub(crate) fn typed(cx: &Cx<'_>, value: Value) -> String {
    let kind = match value.kind() {
        Kind::Number | Kind::Int32 => "number",
        Kind::Bool => "boolean",
        Kind::Undefined | Kind::Empty => "undefined",
        Kind::Null => "object",
        Kind::String => return format!("string \"{}\"", shown(cx, value)),
        Kind::Symbol => "symbol",
        Kind::BigInt => "bigint",
        Kind::Object if ops::is_callable(cx.heap, value) => "function",
        Kind::Object => "object",
    };
    match value.kind() {
        Kind::Number | Kind::Int32 | Kind::Bool | Kind::Null => {
            format!("{kind} {}", shown(cx, value))
        }
        _ => kind.into(),
    }
}

/// The name of the native function that runs.
pub(crate) fn native_name(cx: &Cx<'_>) -> String {
    let callee = cx.heap.vm.natives.last().map(|site| site.callee);
    callee
        .and_then(Value::as_object)
        .and_then(|callee| data_text(cx, callee, Names::key(cx.realm.names.name)))
        .unwrap_or_default()
}

/// The text around a position of the running function, and the place in it.
fn around<R>(cx: &Cx<'_>, pc: usize, read: impl FnOnce(&str, usize) -> Option<R>) -> Option<R> {
    let unit = cx.unit(cx.heap.vm.frames.last()?.unit);
    let source = unit.metadata()?.source.as_ref()?;
    let (line, column) = unit.position(u32::try_from(pc).ok()?)?;
    let (text, range) = source.whole();
    // Counted from the function's own place: its script may be megabytes.
    let (first_line, first_column) = unit.definition()?;
    let definition = source.definition()?;
    let lines = line.checked_sub(first_line)?;
    let columns = match lines {
        0 => column.checked_sub(first_column)?,
        _ => column.checked_sub(1)?,
    };
    let at = definition + offset(&text[definition..], lines, columns)?;
    if !range.contains(&at) {
        return None;
    }
    let mut start = at.saturating_sub(NEAR);
    let mut end = (at + NEAR).min(text.len());
    while start < at && is_continuation(text[start]) {
        start += 1;
    }
    while end > at && end < text.len() && is_continuation(text[end]) {
        end -= 1;
    }
    let near = core::str::from_utf8(&text[start..end]).ok()?;
    read(near, at - start)
}

fn is_continuation(byte: u8) -> bool {
    byte & 0xc0 == 0x80
}

/// The byte that is so many lines further, and then so many characters.
fn offset(text: &[u8], lines: u32, columns: u32) -> Option<usize> {
    /// Counted at a time, which the compiler turns into wide instructions.
    const BLOCK: usize = 4096;
    /// The end of the block at whose end `count` things are still not reached.
    fn skip(text: &[u8], mut from: usize, count: &mut usize, is: fn(u8) -> bool) -> usize {
        while let Some(block) = text.get(from..from + BLOCK) {
            let found = block.iter().filter(|&&byte| is(byte)).count();
            if found >= *count {
                break;
            }
            *count -= found;
            from += BLOCK;
        }
        from
    }
    let mut start = 0;
    let mut lines = lines as usize;
    if lines > 0 {
        let from = skip(text, 0, &mut lines, |byte| byte == b'\n');
        let newline = text[from..]
            .iter()
            .enumerate()
            .filter(|&(_, &byte)| byte == b'\n');
        start = from + newline.map(|(at, _)| at).nth(lines - 1)? + 1;
    }
    let mut characters = columns as usize + 1;
    let from = skip(text, start, &mut characters, |byte| !is_continuation(byte));
    let first = text[from..]
        .iter()
        .enumerate()
        .filter(|&(_, &byte)| !is_continuation(byte));
    let at = first.map(|(at, _)| at).nth(characters.checked_sub(1)?)?;
    Some(from + at)
}

/// What the script calls the callee of the call at `pc`.
pub(crate) fn called(cx: &Cx<'_>, pc: usize) -> Option<String> {
    around(cx, pc, super::naming::called)
}

/// What the script calls the value that the instruction at `pc` iterates.
pub(crate) fn iterated(cx: &Cx<'_>, pc: usize) -> Option<String> {
    // A position that only an earlier instruction has says nothing of it.
    let unit = cx.unit(cx.heap.vm.frames.last()?.unit);
    let after = unit
        .positions()
        .partition_point(|entry| entry.pc as usize <= pc);
    let marked = unit.positions()[..after].last()?.pc as usize;
    let moves = |insn: &Insn| {
        use Opcode::{LoadConst, LoadInt, LoadUndefined, Mov, MovMov, NewArray};
        matches!(
            insn.op,
            LoadConst | LoadInt | LoadUndefined | Mov | MovMov | NewArray
        )
    };
    let between = unit.code.get(marked + 1..pc).unwrap_or_default();
    if !between.iter().all(moves) {
        return None;
    }
    around(cx, pc, super::naming::iterated)
}

/// The message of an object pattern on `null` or `undefined`, whose check
/// is at `pc`: which property it wanted first and of what.
pub(crate) fn destructured(cx: &Cx<'_>, pc: usize, value: Value) -> String {
    let base = shown(cx, value);
    let name = around(cx, pc, super::naming::destructured).unwrap_or_else(|| typed(cx, value));
    // A pattern in a pattern is of the property before it.
    let nested = around(cx, pc, |text, at| {
        text[..at].trim_end().ends_with(':').then_some(())
    });
    let key = cx.heap.vm.frames.last().and_then(|frame| {
        let code = &cx.unit(frame.unit).code;
        let checked = code.get(pc)?.a;
        // The property's read follows, or a pattern in it.
        let next = code.get(pc + 1)?;
        (next.op == Opcode::GetField && next.b == checked)
            .then(|| property::key_text(cx.heap, next.key()))
    });
    match key {
        Some(key) if nested.is_some() => {
            format!("Cannot read properties of {base} (reading '{key}')")
        }
        Some(key) => {
            format!("Cannot destructure property '{key}' of '{name}' as it is {base}.")
        }
        None => format!("Cannot destructure '{name}' as it is {base}."),
    }
}

/// QuickJS's `message` as a browser words it, when it needs nothing more
/// than the message says.
pub(crate) fn translate(cx: &Cx<'_>, kind: ErrorKind, message: &str) -> Option<String> {
    if kind == ErrorKind::Uri {
        return Some("URI malformed".into());
    }
    let fixed = match message {
        "cannot convert to object" => "Cannot convert undefined or null to object",
        "not a function" => return None,
        "invalid array length" => "Invalid array length",
        "empty array" => "Reduce of empty array with no initial value",
        "cannot convert bigint to number" | "bigint argument with unary +" => {
            "Cannot convert a BigInt value to a number"
        }
        "cannot convert symbol to number" => "Cannot convert a Symbol value to a number",
        "cannot convert symbol to string" => "Cannot convert a Symbol value to a string",
        "BigInt division by zero" => "Division by zero",
        "BigInt negative exponent" => "Exponent must be non-negative",
        "BigInt is too large to allocate" | "BigInt is too large" => "Maximum BigInt size exceeded",
        "toPrimitive" => "Cannot convert object to primitive value",
        "radix must be between 2 and 36" => "toString() radix argument must be between 2 and 36",
        "bad normalization form" => "The normalization form should be one of NFC, NFD, NFKC, NFKD.",
        "Date value is NaN" => "Invalid time value",
        "circular prototype chain" => "Cyclic __proto__ value",
        "prototype is immutable" => {
            "Immutable prototype object 'Object.prototype' cannot have their prototype set"
        }
        "invalid value used as WeakMap key" => "Invalid value used as weak map key",
        "invalid value used as WeakSet key" => "Invalid value used in weak set",
        "cannot invoke a running generator" => "Generator is already running",
        "not a Date object" => "this is not a Date object.",
        "not a object" => "CreateListFromArrayLike called on non-object",
        "this is not initialized" => {
            "Must call super constructor in derived class before accessing 'this' or returning from derived constructor"
        }
        "'this' can be initialized only once" => "Super constructor may only be called once",
        "derived class constructor must return an object or undefined" => {
            "Derived constructors may only return object or undefined"
        }
        "regexp must have the 'g' flag" => {
            let method = native_name(cx);
            return Some(format!(
                "String.prototype.{method} called with a non-global RegExp argument"
            ));
        }
        "regexp not supported" => {
            let method = native_name(cx);
            return Some(format!(
                "First argument to String.prototype.{method} must not be a regular expression"
            ));
        }
        "null or undefined are forbidden" => {
            let method = native_name(cx);
            return Some(format!(
                "String.prototype.{method} called on null or undefined"
            ));
        }
        "not a number" => {
            let method = native_name(cx);
            return Some(format!(
                "Number.prototype.{method} requires that 'this' be a Number"
            ));
        }
        "invalid number of digits" => {
            return Some(match native_name(cx).as_str() {
                "toPrecision" => "toPrecision() argument must be between 1 and 100".into(),
                "toExponential" => "toExponential() argument must be between 0 and 100".into(),
                _ => "toFixed() digits argument must be between 0 and 100".into(),
            });
        }
        "must be called with new" => {
            let name = native_name(cx);
            return Some(if name == "Promise" {
                "Promise constructor cannot be invoked without 'new'".into()
            } else {
                format!("Constructor {name} requires 'new'")
            });
        }
        // Of a script's text.
        "unexpected token in expression: ''"
        | "unterminated function body"
        | "unexpected end of comment" => "Unexpected end of input",
        "unexpected end of string" => "Invalid or unexpected token",
        "unexpected end of regexp" => "Invalid regular expression: missing /",
        "return not in a function" => "Illegal return statement",
        "break must be inside loop or switch" => "Illegal break statement",
        "continue must be inside loop" => {
            "Illegal continue statement: no surrounding iteration statement"
        }
        "invalid assignment left-hand side" => "Invalid left-hand side in assignment",
        "missing initializer for const variable" => "Missing initializer in const declaration",
        "'let' is not a valid lexical identifier" => "let is disallowed as a lexically bound name",
        "'super' is only valid in a method" => "'super' keyword unexpected here",
        "import.meta only valid in module code" => "Cannot use 'import.meta' outside a module",
        "invalid keyword: with" => "Strict mode code may not include a with statement",
        _ => return with_names(kind, message),
    };
    Some(fixed.to_string())
}

/// [`translate`] of the messages with a name in them.
fn with_names(kind: ErrorKind, message: &str) -> Option<String> {
    match kind {
        ErrorKind::Reference => {
            if let Some(name) = message.strip_suffix(" is not initialized") {
                return Some(format!("Cannot access '{name}' before initialization"));
            }
            let name = message.strip_suffix("' is not defined")?;
            Some(format!("{} is not defined", name.strip_prefix('\'')?))
        }
        ErrorKind::Syntax => {
            let token = message.strip_prefix("unexpected token in expression: '")?;
            if token.starts_with(['@', '#', '\\']) {
                return Some("Invalid or unexpected token".into());
            }
            Some(format!("Unexpected token '{token}"))
        }
        ErrorKind::Type => {
            for (verb, doing) in [("read", "reading"), ("set", "setting")] {
                let Some(rest) = message
                    .strip_prefix("cannot ")
                    .and_then(|rest| rest.strip_prefix(verb))
                    .and_then(|rest| rest.strip_prefix(" property '"))
                else {
                    continue;
                };
                let (key, base) = rest.rsplit_once("' of ")?;
                return Some(format!(
                    "Cannot {verb} properties of {base} ({doing} '{key}')"
                ));
            }
            None
        }
        _ => None,
    }
}

/// Why `units` are not JSON: QuickJS's `message` for the text at `at`, as a
/// browser words it.
pub(crate) fn json(units: &[u16], message: &str, at: usize) -> Option<String> {
    /// How much of the text to show on either side.
    const CONTEXT: usize = 10;
    let text = |range: core::ops::Range<usize>| String::from_utf16_lossy(&units[range]);
    let whole = || text(0..units.len());
    let end = || Some("Unexpected end of JSON input".to_string());
    // What comes before `at`, without the space.
    let before = |at: usize| {
        let space = |unit: &&u16| !matches!(unit, 0x09 | 0x0a | 0x0d | 0x20);
        units[..at.min(units.len())]
            .iter()
            .rev()
            .find(space)
            .copied()
    };
    let placed = |what: &str, at: usize| {
        let before = &units[..at.min(units.len())];
        let line = before.iter().filter(|&&unit| unit == 0x0a).count() + 1;
        let start = before.iter().rposition(|&unit| unit == 0x0a);
        let column = before.len() - start.map_or(0, |newline| newline + 1) + 1;
        Some(format!(
            "{what} in JSON at position {} (line {line} column {column})",
            before.len()
        ))
    };
    let unexpected = |at: usize| {
        let Some(&unit) = units.get(at) else {
            return end();
        };
        match unit {
            0x22 => return placed("Unexpected string", at),
            0x2d | 0x30..=0x39 => return placed("Unexpected number", at),
            _ => {}
        }
        if matches!(
            whole().as_str(),
            "undefined" | "NaN" | "Infinity" | "[object Object]"
        ) {
            return Some(format!("\"{}\" is not valid JSON", whole()));
        }
        let (mut from, mut to) = (0, units.len());
        let (mut before, mut after) = ("", "");
        if units.len() > 2 * CONTEXT {
            if at >= CONTEXT {
                (from, before) = (at - CONTEXT, "...");
            }
            if at + CONTEXT < units.len() {
                (to, after) = (at + CONTEXT, "...");
            }
        }
        Some(format!(
            "Unexpected token '{}', {before}\"{}\"{after} is not valid JSON",
            text(at..at + 1),
            text(from..to)
        ))
    };
    match message {
        "expecting property name" => placed(
            if before(at) == Some(0x7b) {
                "Expected property name or '}'"
            } else {
                "Expected double-quoted property name"
            },
            at,
        ),
        "expecting ':'" => placed("Expected ':' after property name", at),
        "expecting '}'" => placed("Expected ',' or '}' after property value", at),
        "expecting ']'" => placed("Expected ',' or ']' after array element", at),
        "unexpected data at the end" => {
            placed("Unexpected non-whitespace character after JSON", at)
                .map(|text| text.replacen("after JSON in JSON at", "after JSON at", 1))
        }
        "Unexpected end of JSON input" if at >= units.len() && in_string(units) == Some(true) => {
            placed("Unterminated string", at)
        }
        "Unexpected end of JSON input" => end(),
        "Bad control character in string literal"
        | "Bad escaped character"
        | "Bad Unicode escape"
        | "Unterminated fractional number"
        | "Exponent part is missing a number"
        | "Unexpected number" => placed(message, at),
        _ if at > 0 && units[at - 1] == 0x2d && message.starts_with("Unexpected token '") => {
            placed("No number after minus sign", at)
        }
        "unexpected character" | "unexpected token: ''" => unexpected(at),
        _ if message.starts_with("unexpected token: '") => {
            // The cursor is past a word, which is wrong at its first letter
            // or where it stops being one of the three words.
            let mut start = at.min(units.len());
            while start > 0 && is_word(units[start - 1]) {
                start -= 1;
            }
            let known = ["true", "false", "null"]
                .into_iter()
                .find(|word| word.bytes().next().map(u16::from) == units.get(start).copied());
            let same = known.map_or(0, |word| {
                let rest = units[start..].iter();
                rest.zip(word.bytes())
                    .take_while(|&(&unit, byte)| unit == u16::from(byte))
                    .count()
            });
            if known.is_some_and(|word| word.len() == same) {
                // The word was right, and more follows it.
                let message = match before(start) {
                    None => "unexpected data at the end",
                    Some(0x3a) => "expecting '}'",
                    Some(_) => "expecting ']'",
                };
                return json(units, message, start + same);
            }
            unexpected(start + same)
        }
        _ => None,
    }
}

fn is_word(unit: u16) -> bool {
    char::from_u32(unit.into()).is_some_and(|c| c.is_alphanumeric() || matches!(c, '_' | '$'))
}

/// Whether JSON that is right until its end has a string open there;
/// `None` in the middle of an escape.
fn in_string(units: &[u16]) -> Option<bool> {
    let (mut open, mut i) = (false, 0);
    while i < units.len() {
        match units[i] {
            0x22 => open = !open,
            0x5c if open && i + 1 == units.len() => return None,
            0x5c if open => i += 1,
            _ => {}
        }
        i += 1;
    }
    Some(open)
}

/// `JSON.stringify` met an object that is in itself: `path` are the objects
/// that are open with the key each was found under, `key` where the last
/// one has the first again.
pub(crate) fn circular(
    cx: &Cx<'_>,
    path: &[(ObjectId, Option<PropertyKey>)],
    key: Option<PropertyKey>,
) -> String {
    let made_by = |object: ObjectId| {
        constructor_name(cx, object).map_or_else(
            || "object with constructor 'Object'".into(),
            |name| format!("object with constructor '{name}'"),
        )
    };
    let named = |key: Option<PropertyKey>| match key.map(PropertyKey::kind) {
        Some(crate::KeyKind::Index(index)) => format!("index {index}"),
        _ => format!(
            "property '{}'",
            key.map_or_else(String::new, |key| property::key_text(cx.heap, key))
        ),
    };
    let mut text = String::from("Converting circular structure to JSON\n    --> starting at ");
    if let Some(&(first, _)) = path.first() {
        text.push_str(&made_by(first));
    }
    let line = |&(object, key): &(ObjectId, Option<PropertyKey>)| {
        format!("\n    |     {} -> {}", named(key), made_by(object))
    };
    // Of a long way round the first two and the last.
    let rest = path.get(1..).unwrap_or_default();
    match rest {
        [first, second, _, .., last] => {
            text.push_str(&line(first));
            text.push_str(&line(second));
            if rest.len() > 3 {
                text.push_str("\n    |     ...");
            }
            text.push_str(&line(last));
        }
        _ => rest.iter().for_each(|step| text.push_str(&line(step))),
    }
    text.push_str(&format!("\n    --- {} closes the circle", named(key)));
    text
}

/// Why a pattern cannot be compiled: QuickJS's `message` in the browser's
/// frame, which names the pattern.
pub(crate) fn pattern(source: &[u16], flags: &[u16], message: &str) -> String {
    let (source, flags) = (
        String::from_utf16_lossy(source),
        String::from_utf16_lossy(flags),
    );
    let reason = match message {
        "invalid regular expression flags" => {
            return format!("Invalid flags supplied to RegExp constructor '{flags}'");
        }
        "expecting ')'" => "Unterminated group",
        "unexpected end" if source.ends_with('\\') => "\\ at end of pattern",
        "unexpected end" => "Unterminated character class",
        "nothing to repeat" => "Nothing to repeat",
        "invalid class range" => "Range out of order in character class",
        "invalid group" => "Invalid group",
        "duplicate group name" => "Duplicate capture group name",
        "invalid escape sequence in regular expression" => "Invalid escape",
        "extraneous characters at the end" => "Unmatched ')'",
        message => message,
    };
    format!("Invalid regular expression: /{source}/{flags}: {reason}")
}
