use std::fmt;
use std::marker::PhantomData;

use serde::de::value::MapAccessDeserializer;
use serde::de::{Deserialize, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde_json::Value;

use crate::Usage;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Text(pub Option<String>);

impl Text {
    pub fn as_str(&self) -> &str {
        self.0.as_deref().unwrap_or_default()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Count(pub Option<i64>);

#[derive(Debug, PartialEq, Eq)]
pub struct Object<T>(pub Option<T>);

impl<T> Default for Object<T> {
    fn default() -> Self {
        Self(None)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct List<T>(pub Option<Vec<T>>);

impl<T> Default for List<T> {
    fn default() -> Self {
        Self(None)
    }
}

impl<T> List<Object<T>> {
    pub fn objects(&self) -> impl Iterator<Item = &T> {
        self.0.iter().flatten().filter_map(|entry| entry.0.as_ref())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Checked<T> {
    #[default]
    Absent,
    Valid(T),
    Invalid,
}

impl<T> Checked<T> {
    pub const fn as_ref(&self) -> Option<&T> {
        match self {
            Self::Valid(value) => Some(value),
            Self::Absent | Self::Invalid => None,
        }
    }

    pub const fn is_invalid(&self) -> bool {
        matches!(self, Self::Invalid)
    }

    pub const fn is_absent(&self) -> bool {
        matches!(self, Self::Absent)
    }

    pub fn into_option(self) -> Option<T> {
        match self {
            Self::Valid(value) => Some(value),
            Self::Absent | Self::Invalid => None,
        }
    }
}

pub type CheckedText = Checked<String>;
pub type CheckedInt = Checked<i64>;
pub type CheckedList<T> = Checked<Vec<T>>;

impl CheckedText {
    pub fn as_str(&self) -> Option<&str> {
        self.as_ref().map(String::as_str)
    }
}

struct CheckedObjectVisitor<T>(PhantomData<T>);

impl<'de, T: Deserialize<'de>> Visitor<'de> for CheckedObjectVisitor<T> {
    type Value = Checked<T>;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("any JSON value")
    }

    fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
        Ok(Checked::Absent)
    }

    fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
        T::deserialize(MapAccessDeserializer::new(map)).map(Checked::Valid)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        while seq.next_element::<IgnoredAny>()?.is_some() {}
        Ok(Checked::Invalid)
    }

    fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<Self::Value, E> {
        Ok(Checked::Invalid)
    }

    fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<Self::Value, E> {
        Ok(Checked::Invalid)
    }

    fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<Self::Value, E> {
        Ok(Checked::Invalid)
    }

    fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<Self::Value, E> {
        Ok(Checked::Invalid)
    }

    fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<Self::Value, E> {
        Ok(Checked::Invalid)
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Checked<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(CheckedObjectVisitor(PhantomData))
    }
}

struct CheckedTextVisitor;

impl<'de> Visitor<'de> for CheckedTextVisitor {
    type Value = CheckedText;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("any JSON value")
    }

    fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
        Ok(Checked::Absent)
    }

    fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<Self::Value, E> {
        Ok(Checked::Valid(value.to_owned()))
    }

    fn visit_string<E: serde::de::Error>(self, value: String) -> Result<Self::Value, E> {
        Ok(Checked::Valid(value))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        while seq.next_element::<IgnoredAny>()?.is_some() {}
        Ok(Checked::Invalid)
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
        Ok(Checked::Invalid)
    }

    fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<Self::Value, E> {
        Ok(Checked::Invalid)
    }

    fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<Self::Value, E> {
        Ok(Checked::Invalid)
    }

    fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<Self::Value, E> {
        Ok(Checked::Invalid)
    }

    fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<Self::Value, E> {
        Ok(Checked::Invalid)
    }
}

pub fn deserialize_checked_text<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<CheckedText, D::Error> {
    deserializer.deserialize_any(CheckedTextVisitor)
}

struct CheckedIntVisitor;

impl<'de> Visitor<'de> for CheckedIntVisitor {
    type Value = CheckedInt;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("any JSON value")
    }

    fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
        Ok(Checked::Absent)
    }

    fn visit_i64<E: serde::de::Error>(self, value: i64) -> Result<Self::Value, E> {
        Ok(Checked::Valid(value))
    }

    fn visit_u64<E: serde::de::Error>(self, value: u64) -> Result<Self::Value, E> {
        Ok(i64::try_from(value).map_or(Checked::Invalid, Checked::Valid))
    }

    fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<Self::Value, E> {
        Ok(Checked::Invalid)
    }

    fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<Self::Value, E> {
        Ok(Checked::Invalid)
    }

    fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<Self::Value, E> {
        Ok(Checked::Invalid)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        while seq.next_element::<IgnoredAny>()?.is_some() {}
        Ok(Checked::Invalid)
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
        Ok(Checked::Invalid)
    }
}

pub fn deserialize_checked_int<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<CheckedInt, D::Error> {
    deserializer.deserialize_any(CheckedIntVisitor)
}

struct CheckedListVisitor<T>(PhantomData<T>);

impl<'de, T: Deserialize<'de>> Visitor<'de> for CheckedListVisitor<T> {
    type Value = CheckedList<T>;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("any JSON value")
    }

    fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
        Ok(Checked::Absent)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        let mut items = Vec::new();
        while let Some(item) = seq.next_element::<T>()? {
            items.push(item);
        }
        Ok(Checked::Valid(items))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
        Ok(Checked::Invalid)
    }

    fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<Self::Value, E> {
        Ok(Checked::Invalid)
    }

    fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<Self::Value, E> {
        Ok(Checked::Invalid)
    }

    fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<Self::Value, E> {
        Ok(Checked::Invalid)
    }

    fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<Self::Value, E> {
        Ok(Checked::Invalid)
    }

    fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<Self::Value, E> {
        Ok(Checked::Invalid)
    }
}

pub fn deserialize_checked_list<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<CheckedList<T>, D::Error> {
    deserializer.deserialize_any(CheckedListVisitor(PhantomData))
}

static EMPTY_ITEM: OutputItem = OutputItem {
    kind: Text(None),
    status: Text(None),
    phase: Text(None),
    content: Parts(None),
    action: Object(None),
    result: Text(None),
};

pub fn output_items(items: Option<&[Checked<OutputItem>]>) -> impl Iterator<Item = &OutputItem> {
    items
        .into_iter()
        .flatten()
        .map(|item| item.as_ref().unwrap_or(&EMPTY_ITEM))
}

const SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

fn exact_integer(value: f64) -> Option<i64> {
    if !value.is_finite() || value.abs() > SAFE_INTEGER {
        return None;
    }
    crate::de::truncate_i64(value)
}

#[derive(Debug, PartialEq, Eq)]
pub struct Parts<T>(pub Option<Vec<T>>);

impl<T> Default for Parts<T> {
    fn default() -> Self {
        Self(None)
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Parts<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let Some(slots) = List::<Checked<T>>::deserialize(deserializer)?.0 else {
            return Ok(Self(None));
        };
        let mut parts = Vec::with_capacity(slots.len());
        for slot in slots {
            match slot {
                Checked::Valid(part) => parts.push(part),
                Checked::Absent => {}
                Checked::Invalid => return Ok(Self(None)),
            }
        }
        Ok(Self(Some(parts)))
    }
}

#[derive(Clone, Copy)]
enum Leaf {
    Text,
    Count,
}

struct LeafVisitor(Leaf);

enum LeafValue {
    Text(Option<String>),
    Count(Option<i64>),
}

impl LeafVisitor {
    const fn none(&self) -> LeafValue {
        match self.0 {
            Leaf::Text => LeafValue::Text(None),
            Leaf::Count => LeafValue::Count(None),
        }
    }
}

impl<'de> Visitor<'de> for LeafVisitor {
    type Value = LeafValue;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("any JSON value")
    }

    fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<Self::Value, E> {
        Ok(match self.0 {
            Leaf::Text => LeafValue::Text(Some(value.to_owned())),
            Leaf::Count => LeafValue::Count(value.parse().ok()),
        })
    }

    fn visit_string<E: serde::de::Error>(self, value: String) -> Result<Self::Value, E> {
        Ok(match self.0 {
            Leaf::Text => LeafValue::Text(Some(value)),
            Leaf::Count => LeafValue::Count(value.parse().ok()),
        })
    }

    fn visit_i64<E: serde::de::Error>(self, value: i64) -> Result<Self::Value, E> {
        Ok(match self.0 {
            Leaf::Count => LeafValue::Count(Some(value)),
            Leaf::Text => LeafValue::Text(Some(value.to_string())),
        })
    }

    fn visit_u64<E: serde::de::Error>(self, value: u64) -> Result<Self::Value, E> {
        Ok(match self.0 {
            Leaf::Count => LeafValue::Count(i64::try_from(value).ok()),
            Leaf::Text => LeafValue::Text(Some(value.to_string())),
        })
    }

    fn visit_f64<E: serde::de::Error>(self, value: f64) -> Result<Self::Value, E> {
        Ok(match self.0 {
            Leaf::Count => LeafValue::Count(exact_integer(value)),
            Leaf::Text => LeafValue::Text(Some(value.to_string())),
        })
    }

    fn visit_bool<E: serde::de::Error>(self, value: bool) -> Result<Self::Value, E> {
        Ok(match self.0 {
            Leaf::Count => LeafValue::Count(Some(i64::from(value))),
            Leaf::Text => LeafValue::Text(Some(value.to_string())),
        })
    }

    fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
        Ok(self.none())
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut sequence: A) -> Result<Self::Value, A::Error> {
        while sequence.next_element::<IgnoredAny>()?.is_some() {}
        Ok(self.none())
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
        Ok(self.none())
    }
}

impl<'de> Deserialize<'de> for Text {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        match deserializer.deserialize_any(LeafVisitor(Leaf::Text))? {
            LeafValue::Text(text) => Ok(Self(text)),
            LeafValue::Count(_) => Ok(Self(None)),
        }
    }
}

impl<'de> Deserialize<'de> for Count {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        match deserializer.deserialize_any(LeafVisitor(Leaf::Count))? {
            LeafValue::Count(count) => Ok(Self(count)),
            LeafValue::Text(_) => Ok(Self(None)),
        }
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Object<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Checked::<T>::deserialize(deserializer).map(|value| Self(value.into_option()))
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for List<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserialize_checked_list(deserializer).map(|value| Self(value.into_option()))
    }
}

fn present<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Text>, D::Error> {
    Text::deserialize(deserializer).map(Some)
}

#[derive(Debug, serde::Deserialize)]
pub struct CompletedEvent {
    #[serde(
        rename = "type",
        default,
        deserialize_with = "deserialize_checked_text"
    )]
    pub kind: CheckedText,
    #[serde(default)]
    pub delta: Option<Value>,
    #[serde(default)]
    pub error: Option<Value>,
    #[serde(default)]
    pub response: Checked<CompletedResponse>,
}

#[derive(Debug, serde::Deserialize)]
#[serde(bound(deserialize = "T: Deserialize<'de>, U: Deserialize<'de>"))]
pub struct CompletedResponse<T = OutputItem, U = ResponseUsage> {
    #[serde(default, deserialize_with = "deserialize_checked_text")]
    pub model: CheckedText,
    #[serde(default, deserialize_with = "present")]
    pub status: Option<Text>,
    #[serde(default)]
    pub usage: Checked<U>,
    #[serde(default, deserialize_with = "deserialize_checked_text")]
    pub service_tier: CheckedText,
    #[serde(default, deserialize_with = "deserialize_checked_list")]
    pub output: CheckedList<Checked<T>>,
    #[serde(default)]
    pub(super) error: Checked<Coded>,
    #[serde(default)]
    pub(super) incomplete_details: Checked<Incomplete>,
}

impl<T, U> CompletedResponse<T, U> {
    pub fn has_invalid_shape(&self) -> bool {
        self.model.is_invalid()
            || self.service_tier.is_invalid()
            || self.usage.is_invalid()
            || self.output.is_invalid()
            || self
                .output
                .as_ref()
                .is_some_and(|items| items.iter().any(Checked::is_invalid))
    }

    pub fn completed(&self) -> bool {
        self.status
            .as_ref()
            .is_none_or(|status| status.as_str() == "completed")
    }
}

#[derive(Debug, Default, serde::Deserialize)]
pub(super) struct Coded {
    #[serde(default, deserialize_with = "deserialize_checked_text")]
    pub code: CheckedText,
}

#[derive(Debug, Default, serde::Deserialize)]
pub(super) struct Incomplete {
    #[serde(default, deserialize_with = "deserialize_checked_text")]
    pub reason: CheckedText,
}

#[derive(Debug, Default, serde::Deserialize)]
pub struct ResponseUsage {
    #[serde(default)]
    pub input_tokens: Count,
    #[serde(default)]
    pub output_tokens: Count,
    #[serde(default)]
    pub total_tokens: Count,
    #[serde(default)]
    pub input_tokens_details: Object<InputDetails>,
    #[serde(default)]
    pub output_tokens_details: Object<OutputDetails>,
}

impl From<&ResponseUsage> for Usage {
    fn from(usage: &ResponseUsage) -> Self {
        let input = usage.input_tokens_details.0.as_ref();
        let output = usage.output_tokens_details.0.as_ref();
        Self {
            input: usage.input_tokens.0,
            output: usage.output_tokens.0,
            total: usage.total_tokens.0,
            cached_input: input.and_then(|details| details.cached_tokens.0),
            cache_write: input.and_then(|details| details.cache_write_tokens.0),
            reasoning_output: output.and_then(|details| details.reasoning_tokens.0),
            tool_use_input: None,
        }
    }
}

#[derive(Debug, Default, serde::Deserialize)]
pub struct InputDetails {
    #[serde(default)]
    pub cached_tokens: Count,
    #[serde(default)]
    pub cache_write_tokens: Count,
}

#[derive(Debug, Default, serde::Deserialize)]
pub struct OutputDetails {
    #[serde(default)]
    pub reasoning_tokens: Count,
}

#[derive(Debug, Default, serde::Deserialize)]
pub struct OutputItem {
    #[serde(rename = "type", default)]
    pub kind: Text,
    #[serde(default)]
    pub status: Text,
    #[serde(default)]
    pub phase: Text,
    #[serde(default)]
    pub content: Parts<ContentPart>,
    #[serde(default)]
    pub action: Object<Action>,
    #[serde(default)]
    pub result: Text,
}

#[derive(Debug, Default, serde::Deserialize)]
pub struct ContentPart {
    #[serde(rename = "type", default)]
    pub kind: Text,
    #[serde(default)]
    pub text: Text,
    #[serde(default)]
    pub annotations: List<Object<Annotation>>,
}

#[derive(Debug, Default, serde::Deserialize)]
pub struct Annotation {
    #[serde(rename = "type", default)]
    pub kind: Text,
    #[serde(default)]
    pub title: Text,
    #[serde(default)]
    pub url: Text,
}

#[derive(Debug, Default, serde::Deserialize)]
pub struct Action {
    #[serde(rename = "type", default)]
    pub kind: Text,
}

impl OutputItem {
    pub fn parts(&self) -> impl Iterator<Item = &ContentPart> {
        self.content.0.as_deref().unwrap_or_default().iter()
    }

    pub fn is(&self, kind: &str) -> bool {
        self.kind.as_str() == kind
    }
}
