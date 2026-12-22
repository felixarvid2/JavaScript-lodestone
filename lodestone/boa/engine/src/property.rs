//! Property keys, attributes and descriptors.

use bitflags::bitflags;

use crate::value::JsSymbol;
use crate::{Context, JsResult, JsString, JsValue, JsVariant};

bitflags! {
    /// The attributes of a property.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    pub struct Attribute: u8 {
        const WRITABLE = 1;
        const ENUMERABLE = 2;
        const CONFIGURABLE = 4;
        const READONLY = 0;
        const NON_ENUMERABLE = 0;
        const PERMANENT = 0;
    }
}

impl Default for Attribute {
    fn default() -> Self {
        Attribute::empty()
    }
}

impl Attribute {
    pub const fn writable(self) -> bool {
        self.contains(Self::WRITABLE)
    }

    pub const fn enumerable(self) -> bool {
        self.contains(Self::ENUMERABLE)
    }

    pub const fn configurable(self) -> bool {
        self.contains(Self::CONFIGURABLE)
    }
}

/// An array index: any `u32` but the last.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NonMaxU32(u32);

impl NonMaxU32 {
    pub const fn new(index: u32) -> Option<Self> {
        if index == u32::MAX {
            None
        } else {
            Some(NonMaxU32(index))
        }
    }

    pub const fn get(self) -> u32 {
        self.0
    }
}

/// The name of a property.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum PropertyKey {
    String(JsString),
    Symbol(JsSymbol),
    Index(NonMaxU32),
}

/// The array index `text` spells canonically.
fn array_index(text: &JsString) -> Option<NonMaxU32> {
    oxide_core::heap::string::array_index(text.len(), text.iter()).and_then(NonMaxU32::new)
}

impl From<JsString> for PropertyKey {
    fn from(text: JsString) -> Self {
        match array_index(&text) {
            Some(index) => PropertyKey::Index(index),
            None => PropertyKey::String(text),
        }
    }
}

impl From<&JsString> for PropertyKey {
    fn from(text: &JsString) -> Self {
        text.clone().into()
    }
}

impl From<&str> for PropertyKey {
    fn from(text: &str) -> Self {
        JsString::from(text).into()
    }
}

impl From<String> for PropertyKey {
    fn from(text: String) -> Self {
        JsString::from(text).into()
    }
}

impl From<crate::JsStr<'_>> for PropertyKey {
    fn from(text: crate::JsStr<'_>) -> Self {
        JsString::from(text).into()
    }
}

impl From<JsSymbol> for PropertyKey {
    fn from(symbol: JsSymbol) -> Self {
        PropertyKey::Symbol(symbol)
    }
}

impl From<NonMaxU32> for PropertyKey {
    fn from(index: NonMaxU32) -> Self {
        PropertyKey::Index(index)
    }
}

macro_rules! index_keys {
    ($($type:ty)*) => {$(
        impl From<$type> for PropertyKey {
            fn from(index: $type) -> Self {
                match u32::try_from(index).ok().and_then(NonMaxU32::new) {
                    Some(index) => PropertyKey::Index(index),
                    None => PropertyKey::String(index.to_string().into()),
                }
            }
        }
    )*};
}

index_keys!(u8 u16 u32 u64 usize i32 i64);

impl From<PropertyKey> for JsValue {
    fn from(key: PropertyKey) -> Self {
        match key {
            PropertyKey::String(text) => text.into(),
            PropertyKey::Symbol(symbol) => symbol.into(),
            PropertyKey::Index(index) => JsString::from(index.get().to_string()).into(),
        }
    }
}

impl From<&PropertyKey> for JsValue {
    fn from(key: &PropertyKey) -> Self {
        key.clone().into()
    }
}

impl std::fmt::Display for PropertyKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PropertyKey::String(text) => f.write_str(&text.to_std_string_escaped()),
            PropertyKey::Symbol(symbol) => std::fmt::Debug::fmt(symbol, f),
            PropertyKey::Index(index) => index.get().fmt(f),
        }
    }
}

/// A property descriptor: absent fields are `None`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PropertyDescriptor {
    value: Option<JsValue>,
    get: Option<JsValue>,
    set: Option<JsValue>,
    writable: Option<bool>,
    enumerable: Option<bool>,
    configurable: Option<bool>,
}

impl PropertyDescriptor {
    pub fn builder() -> PropertyDescriptorBuilder {
        PropertyDescriptorBuilder::new()
    }

    pub fn is_accessor_descriptor(&self) -> bool {
        self.get.is_some() || self.set.is_some()
    }

    pub fn is_data_descriptor(&self) -> bool {
        self.value.is_some() || self.writable.is_some()
    }

    pub fn is_generic_descriptor(&self) -> bool {
        !self.is_accessor_descriptor() && !self.is_data_descriptor()
    }

    pub fn enumerable(&self) -> Option<bool> {
        self.enumerable
    }

    pub fn configurable(&self) -> Option<bool> {
        self.configurable
    }

    pub fn writable(&self) -> Option<bool> {
        self.writable
    }

    pub fn value(&self) -> Option<&JsValue> {
        self.value.as_ref()
    }

    pub fn get(&self) -> Option<&JsValue> {
        self.get.as_ref()
    }

    pub fn set(&self) -> Option<&JsValue> {
        self.set.as_ref()
    }

    /// # Panics
    ///
    /// Panics for an absent field, as do the ones below.
    pub fn expect_enumerable(&self) -> bool {
        self.enumerable.expect("[[Enumerable]]")
    }

    pub fn expect_configurable(&self) -> bool {
        self.configurable.expect("[[Configurable]]")
    }

    pub fn expect_writable(&self) -> bool {
        self.writable.expect("[[Writable]]")
    }

    pub fn expect_value(&self) -> &JsValue {
        self.value.as_ref().expect("[[Value]]")
    }
}

/// Builds a [`PropertyDescriptor`].
#[derive(Clone, Debug, Default)]
pub struct PropertyDescriptorBuilder(PropertyDescriptor);

impl PropertyDescriptorBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn value<V: Into<JsValue>>(mut self, value: V) -> Self {
        self.0.value = Some(value.into());
        self
    }

    pub fn get<V: Into<JsValue>>(mut self, get: V) -> Self {
        self.0.get = Some(accessor(get.into()));
        self
    }

    pub fn set<V: Into<JsValue>>(mut self, set: V) -> Self {
        self.0.set = Some(accessor(set.into()));
        self
    }

    pub fn maybe_value<V: Into<JsValue>>(mut self, value: Option<V>) -> Self {
        self.0.value = value.map(Into::into);
        self
    }

    pub fn maybe_get<V: Into<JsValue>>(mut self, get: Option<V>) -> Self {
        self.0.get = get.map(Into::into).map(accessor);
        self
    }

    pub fn maybe_set<V: Into<JsValue>>(mut self, set: Option<V>) -> Self {
        self.0.set = set.map(Into::into).map(accessor);
        self
    }

    pub fn writable(mut self, writable: bool) -> Self {
        self.0.writable = Some(writable);
        self
    }

    pub fn enumerable(mut self, enumerable: bool) -> Self {
        self.0.enumerable = Some(enumerable);
        self
    }

    pub fn configurable(mut self, configurable: bool) -> Self {
        self.0.configurable = Some(configurable);
        self
    }

    pub fn maybe_writable(mut self, writable: Option<bool>) -> Self {
        self.0.writable = writable;
        self
    }

    pub fn maybe_enumerable(mut self, enumerable: Option<bool>) -> Self {
        self.0.enumerable = enumerable;
        self
    }

    pub fn maybe_configurable(mut self, configurable: Option<bool>) -> Self {
        self.0.configurable = configurable;
        self
    }

    pub fn build(self) -> PropertyDescriptor {
        self.0
    }
}

/// An absent accessor half is `undefined`, never `null`.
fn accessor(value: JsValue) -> JsValue {
    if value.is_null() {
        JsValue::undefined()
    } else {
        value
    }
}

impl From<PropertyDescriptorBuilder> for PropertyDescriptor {
    fn from(builder: PropertyDescriptorBuilder) -> Self {
        builder.build()
    }
}

impl Context<'_> {
    /// `key` for the heap; a string's atom is rooted until the operation
    /// ends.
    pub(crate) fn key(&mut self, key: &PropertyKey) -> JsResult<oxide_core::PropertyKey> {
        let made = match key {
            PropertyKey::Index(index) => match oxide_core::PropertyKey::index(index.get()) {
                Some(key) => return Ok(key),
                None => self
                    .cx()
                    .key_from_latin1(index.get().to_string().as_bytes()),
            },
            PropertyKey::String(text) => match text.as_str() {
                crate::JsStr::Latin1(units) => self.cx().key_from_latin1(units),
                crate::JsStr::Utf16(units) => self.cx().key_from_units(units),
            },
            PropertyKey::Symbol(symbol) => {
                let value = self.lower(&JsValue(JsVariant::Symbol(symbol.clone())))?;
                return Ok(self.cx().key_from_symbol(value).expect("a symbol"));
            }
        };
        let key = made.map_err(|error| self.heap_error(error))?;
        if let Some(value) = key.heap_value() {
            self.temp(value);
        }
        Ok(key)
    }

    pub(crate) fn lift_key(&mut self, key: oxide_core::PropertyKey) -> PropertyKey {
        use oxide_core::heap::atom::KeyKind;
        match key.kind() {
            KeyKind::Index(index) => index.into(),
            KeyKind::String(id) => match self.lift(oxide_core::Value::string(id)).0 {
                // An index too large for the heap's own index keys is one here.
                JsVariant::String(text) => text.into(),
                _ => PropertyKey::String(JsString::default()),
            },
            KeyKind::Symbol(id) => match self.lift(oxide_core::Value::symbol(id)).0 {
                JsVariant::Symbol(symbol) => PropertyKey::Symbol(symbol),
                _ => PropertyKey::String(JsString::default()),
            },
        }
    }

    pub(crate) fn lower_descriptor(
        &mut self,
        descriptor: &PropertyDescriptor,
    ) -> JsResult<oxide_core::PropertyDescriptor> {
        let mut lower = |value: &Option<JsValue>| match value {
            Some(value) => self.lower(value).map(Some),
            None => Ok(None),
        };
        Ok(oxide_core::PropertyDescriptor {
            value: lower(&descriptor.value)?,
            get: lower(&descriptor.get)?,
            set: lower(&descriptor.set)?,
            writable: descriptor.writable,
            enumerable: descriptor.enumerable,
            configurable: descriptor.configurable,
        })
    }

    pub(crate) fn lift_descriptor(
        &mut self,
        descriptor: &oxide_core::PropertyDescriptor,
    ) -> PropertyDescriptor {
        PropertyDescriptor {
            value: descriptor.value.map(|value| self.lift(value)),
            get: descriptor.get.map(|value| self.lift(value)),
            set: descriptor.set.map(|value| self.lift(value)),
            writable: descriptor.writable,
            enumerable: descriptor.enumerable,
            configurable: descriptor.configurable,
        }
    }
}
