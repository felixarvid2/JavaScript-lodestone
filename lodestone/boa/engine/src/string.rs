//! Strings that live outside the heap: Latin-1 or UTF-16, shared.

use std::borrow::Cow;
use std::cmp::Ordering;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

/// The units of a string: Latin-1 whenever every unit fits, so equal strings
/// have equal representations.
#[derive(Clone)]
pub(crate) enum Units {
    /// ASCII in the binary.
    Static(&'static [u8]),
    Latin1(Rc<[u8]>),
    Utf16(Rc<[u16]>),
}

/// A JavaScript string.
#[derive(Clone)]
pub struct JsString(pub(crate) Units);

/// A borrowed JavaScript string.
#[derive(Clone, Copy)]
pub enum JsStr<'a> {
    Latin1(&'a [u8]),
    Utf16(&'a [u16]),
}

/// Makes a [`JsString`]: `js_string!()`, of one value, or of several joined.
#[macro_export]
macro_rules! js_string {
    () => {
        $crate::JsString::default()
    };
    ($text:literal) => {
        $crate::JsString::from_static($text)
    };
    ($value:expr) => {
        $crate::JsString::from($value)
    };
    ($($part:expr),+ $(,)?) => {
        $crate::JsString::concat_array(&[$($crate::string::ToJsStr::to_js_str(&$part)),+])
    };
}

/// A borrowed string from a literal.
#[macro_export]
macro_rules! js_str {
    () => {
        $crate::JsStr::Latin1(&[])
    };
    ($text:literal) => {
        $crate::JsStr::from_ascii($text)
    };
}

/// What `js_string!` joins.
pub trait ToJsStr {
    fn to_js_str(&self) -> JsString;
}

impl ToJsStr for &str {
    fn to_js_str(&self) -> JsString {
        JsString::from(*self)
    }
}

impl ToJsStr for String {
    fn to_js_str(&self) -> JsString {
        JsString::from(self.as_str())
    }
}

impl ToJsStr for JsString {
    fn to_js_str(&self) -> JsString {
        self.clone()
    }
}

impl ToJsStr for &JsString {
    fn to_js_str(&self) -> JsString {
        (*self).clone()
    }
}

impl ToJsStr for JsStr<'_> {
    fn to_js_str(&self) -> JsString {
        JsString::from(*self)
    }
}

impl<'a> JsStr<'a> {
    /// `text` must be ASCII.
    pub const fn from_ascii(text: &'a str) -> Self {
        assert!(text.is_ascii());
        JsStr::Latin1(text.as_bytes())
    }

    pub const fn len(self) -> usize {
        match self {
            JsStr::Latin1(units) => units.len(),
            JsStr::Utf16(units) => units.len(),
        }
    }

    pub const fn is_empty(self) -> bool {
        self.len() == 0
    }

    pub fn get(self, index: usize) -> Option<u16> {
        match self {
            JsStr::Latin1(units) => units.get(index).map(|&unit| u16::from(unit)),
            JsStr::Utf16(units) => units.get(index).copied(),
        }
    }

    pub fn iter(self) -> impl DoubleEndedIterator<Item = u16> + ExactSizeIterator + Clone + 'a {
        (0..self.len()).map(move |index| match self {
            JsStr::Latin1(units) => u16::from(units[index]),
            JsStr::Utf16(units) => units[index],
        })
    }

    pub fn to_vec(self) -> Vec<u16> {
        match self {
            JsStr::Latin1(units) => units.iter().map(|&unit| u16::from(unit)).collect(),
            JsStr::Utf16(units) => units.to_vec(),
        }
    }

    pub fn is_latin1(self) -> bool {
        matches!(self, JsStr::Latin1(_))
    }

    /// The text, or `None` when a surrogate is alone.
    fn text(self) -> Option<String> {
        match self {
            JsStr::Latin1(units) => Some(latin1_text(units)),
            JsStr::Utf16(units) => String::from_utf16(units).ok(),
        }
    }
}

fn latin1_text(units: &[u8]) -> String {
    match std::str::from_utf8(units) {
        Ok(text) if units.is_ascii() => text.to_owned(),
        _ => units.iter().map(|&unit| char::from(unit)).collect(),
    }
}

impl JsString {
    pub fn from_static(text: &'static str) -> Self {
        if text.is_ascii() {
            JsString(Units::Static(text.as_bytes()))
        } else {
            JsString::from(text)
        }
    }

    pub fn as_str(&self) -> JsStr<'_> {
        match &self.0 {
            Units::Static(units) => JsStr::Latin1(units),
            Units::Latin1(units) => JsStr::Latin1(units),
            Units::Utf16(units) => JsStr::Utf16(units),
        }
    }

    pub fn len(&self) -> usize {
        self.as_str().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn iter(&self) -> impl DoubleEndedIterator<Item = u16> + ExactSizeIterator + Clone + '_ {
        self.as_str().iter()
    }

    pub fn to_vec(&self) -> Vec<u16> {
        self.as_str().to_vec()
    }

    pub fn code_unit_at(&self, index: usize) -> Option<u16> {
        self.as_str().get(index)
    }

    /// The units from `start` to before `end`, both cut to the length.
    pub fn slice(&self, start: usize, end: usize) -> JsString {
        let end = end.min(self.len());
        self.get(start.min(end)..end).unwrap_or_default()
    }

    /// The part `range` names.
    ///
    /// # Panics
    ///
    /// Panics when `range` is out of bounds.
    pub fn get_expect(&self, range: impl std::ops::RangeBounds<usize>) -> JsString {
        self.get(range).expect("a range within the string")
    }

    /// The part `range` names; `None` out of bounds.
    pub fn get(&self, range: impl std::ops::RangeBounds<usize>) -> Option<JsString> {
        let range = (range.start_bound().cloned(), range.end_bound().cloned());
        match self.as_str() {
            JsStr::Latin1(units) => units.get(range).map(JsString::from_latin1),
            JsStr::Utf16(units) => units.get(range).map(JsString::from),
        }
    }

    pub fn from_latin1(units: &[u8]) -> Self {
        JsString(Units::Latin1(units.into()))
    }

    pub fn concat(left: JsStr<'_>, right: JsStr<'_>) -> Self {
        Self::concat_array(&[left.into(), right.into()])
    }

    pub fn concat_array(parts: &[JsString]) -> Self {
        if parts.iter().all(|part| part.as_str().is_latin1()) {
            let mut units = Vec::with_capacity(parts.iter().map(JsString::len).sum());
            for part in parts {
                if let JsStr::Latin1(part) = part.as_str() {
                    units.extend_from_slice(part);
                }
            }
            return JsString(Units::Latin1(units.into()));
        }
        JsString(Units::Utf16(
            parts.iter().flat_map(JsString::iter).collect(),
        ))
    }

    /// The text; an error when a surrogate is alone.
    pub fn to_std_string(&self) -> Result<String, std::string::FromUtf16Error> {
        match self.as_str() {
            JsStr::Latin1(units) => Ok(latin1_text(units)),
            JsStr::Utf16(units) => String::from_utf16(units),
        }
    }

    /// The text with U+FFFD for each lone surrogate.
    pub fn to_std_string_lossy(&self) -> String {
        match self.as_str() {
            JsStr::Latin1(units) => latin1_text(units),
            JsStr::Utf16(units) => String::from_utf16_lossy(units),
        }
    }

    /// The text with `\uXXXX` for each lone surrogate.
    pub fn to_std_string_escaped(&self) -> String {
        if let Some(text) = self.as_str().text() {
            return text;
        }
        let mut text = String::with_capacity(self.len());
        for unit in char::decode_utf16(self.iter()) {
            match unit {
                Ok(unit) => text.push(unit),
                Err(error) => {
                    let _ = fmt::Write::write_fmt(
                        &mut text,
                        format_args!("\\u{:04X}", error.unpaired_surrogate()),
                    );
                }
            }
        }
        text
    }

    pub fn display_escaped(&self) -> impl fmt::Display {
        self.to_std_string_escaped()
    }

    pub fn display_lossy(&self) -> impl fmt::Display {
        self.to_std_string_lossy()
    }

    /// The number `StringToNumber` gives for a plain decimal, else NaN.
    pub fn to_number(&self) -> f64 {
        let text = self.to_std_string_lossy();
        let text = text.trim();
        if text.is_empty() {
            return 0.0;
        }
        match text {
            "Infinity" | "+Infinity" => return f64::INFINITY,
            "-Infinity" => return f64::NEG_INFINITY,
            _ => {}
        }
        for (prefix, radix) in [
            ("0x", 16),
            ("0X", 16),
            ("0o", 8),
            ("0O", 8),
            ("0b", 2),
            ("0B", 2),
        ] {
            if let Some(digits) = text.strip_prefix(prefix) {
                if digits.is_empty() {
                    return f64::NAN;
                }
                return digits
                    .chars()
                    .try_fold(0.0, |value, digit| {
                        digit
                            .to_digit(radix)
                            .map(|digit| value * f64::from(radix) + f64::from(digit))
                    })
                    .unwrap_or(f64::NAN);
            }
        }
        if text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'+' | b'-' | b'.' | b'e' | b'E'))
        {
            text.parse().unwrap_or(f64::NAN)
        } else {
            f64::NAN
        }
    }
}

impl Default for JsString {
    fn default() -> Self {
        JsString(Units::Static(&[]))
    }
}

/// The code units of `text`, whose long stretches of ASCII are copied and not
/// decoded.
fn wide_units(text: &str) -> Vec<u16> {
    let mut units = Vec::with_capacity(text.len());
    let mut rest = text;
    while !rest.is_empty() {
        let ascii = rest
            .bytes()
            .position(|byte| !byte.is_ascii())
            .unwrap_or(rest.len());
        units.extend(rest.as_bytes()[..ascii].iter().map(|&byte| u16::from(byte)));
        rest = &rest[ascii..];
        let wide = rest
            .bytes()
            .position(|byte| byte.is_ascii())
            .unwrap_or(rest.len());
        units.extend(rest[..wide].encode_utf16());
        rest = &rest[wide..];
    }
    units
}

impl From<&str> for JsString {
    fn from(text: &str) -> Self {
        if text.is_ascii() {
            JsString(Units::Latin1(text.as_bytes().into()))
        } else {
            JsString::from(wide_units(text).as_slice())
        }
    }
}

impl From<String> for JsString {
    fn from(text: String) -> Self {
        JsString::from(text.as_str())
    }
}

impl From<&String> for JsString {
    fn from(text: &String) -> Self {
        JsString::from(text.as_str())
    }
}

impl From<Cow<'_, str>> for JsString {
    fn from(text: Cow<'_, str>) -> Self {
        JsString::from(&*text)
    }
}

impl From<&[u16]> for JsString {
    fn from(units: &[u16]) -> Self {
        if units.iter().all(|&unit| unit <= 0xFF) {
            JsString(Units::Latin1(
                units.iter().map(|&unit| unit as u8).collect(),
            ))
        } else {
            JsString(Units::Utf16(units.into()))
        }
    }
}

impl From<Vec<u16>> for JsString {
    fn from(units: Vec<u16>) -> Self {
        JsString::from(units.as_slice())
    }
}

impl<const N: usize> From<&[u16; N]> for JsString {
    fn from(units: &[u16; N]) -> Self {
        JsString::from(units.as_slice())
    }
}

impl From<JsStr<'_>> for JsString {
    fn from(text: JsStr<'_>) -> Self {
        match text {
            JsStr::Latin1(units) => JsString::from_latin1(units),
            JsStr::Utf16(units) => JsString::from(units),
        }
    }
}

impl From<&JsString> for JsString {
    fn from(text: &JsString) -> Self {
        text.clone()
    }
}

impl PartialEq for JsStr<'_> {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (JsStr::Latin1(a), JsStr::Latin1(b)) => a == b,
            (JsStr::Utf16(a), JsStr::Utf16(b)) => a == b,
            _ => self.len() == other.len() && self.iter().eq(other.iter()),
        }
    }
}

impl Eq for JsStr<'_> {}

impl PartialEq for JsString {
    fn eq(&self, other: &Self) -> bool {
        self.as_str() == other.as_str()
    }
}

impl Eq for JsString {}

impl PartialEq<str> for JsString {
    fn eq(&self, other: &str) -> bool {
        match self.as_str() {
            JsStr::Latin1(units) if other.is_ascii() => units == other.as_bytes(),
            units => units.iter().eq(other.encode_utf16()),
        }
    }
}

impl PartialEq<&str> for JsString {
    fn eq(&self, other: &&str) -> bool {
        *self == **other
    }
}

impl PartialEq<JsString> for str {
    fn eq(&self, other: &JsString) -> bool {
        *other == *self
    }
}

impl PartialEq<JsString> for &str {
    fn eq(&self, other: &JsString) -> bool {
        *other == **self
    }
}

impl PartialEq<JsStr<'_>> for JsString {
    fn eq(&self, other: &JsStr<'_>) -> bool {
        self.as_str() == *other
    }
}

impl PartialEq<str> for JsStr<'_> {
    fn eq(&self, other: &str) -> bool {
        self.iter().eq(other.encode_utf16())
    }
}

impl PartialEq<&str> for JsStr<'_> {
    fn eq(&self, other: &&str) -> bool {
        *self == **other
    }
}

impl PartialOrd for JsString {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for JsString {
    fn cmp(&self, other: &Self) -> Ordering {
        self.iter().cmp(other.iter())
    }
}

impl Hash for JsString {
    fn hash<H: Hasher>(&self, state: &mut H) {
        state.write_usize(self.len());
        for unit in self.iter() {
            state.write_u16(unit);
        }
    }
}

impl fmt::Debug for JsString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&self.to_std_string_escaped(), f)
    }
}

impl std::str::FromStr for JsString {
    type Err = std::convert::Infallible;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Ok(JsString::from(text))
    }
}

impl boa_gc::Finalize for JsString {}

impl boa_gc::Trace for JsString {
    fn trace(&self, _: &mut boa_gc::Tracer<'_, '_>) {}
    fn run_finalizer(&self) {}
}
