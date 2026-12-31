use serde::de::IntoDeserializer;
use serde::{Deserialize, Deserializer, Serialize};

use super::{Catalog, Category, PlaceKind, Topic, playable_name};
use crate::scope::digest;

#[derive(Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GeneratedTopic {
    pub(crate) name: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "kind"
    )]
    pub(crate) place_kind: Option<PlaceKind>,
}

fn kind<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<PlaceKind>, D::Error> {
    String::deserialize(deserializer)
        .and_then(|value| PlaceKind::deserialize(value.into_deserializer()))
        .map(Some)
}

impl GeneratedTopic {
    fn archived(
        category: Category,
        hash: &str,
        name: &str,
        place_kind: Option<PlaceKind>,
        captured: bool,
    ) -> Result<bool, &'static str> {
        if place_kind.is_some() != (captured && category == Category::Place) {
            return Err("inconsistent generated topic");
        }
        let Some(topic) = Catalog::archived_topic(category, hash) else {
            return Ok(false);
        };
        if topic.name != name || (captured && topic.declared_place_kind() != place_kind) {
            return Err("inconsistent archived topic");
        }
        Ok(true)
    }

    pub(crate) fn capture(topic: &Topic, hash: &str) -> Result<Option<Self>, &'static str> {
        let place_kind = topic.place_kind();
        if Self::archived(topic.category, hash, &topic.name, place_kind, true)? {
            return Ok(None);
        }
        Ok(Some(Self {
            name: topic.name.trim().to_owned(),
            place_kind,
        }))
    }

    pub(crate) fn validated(
        self,
        category: Category,
        hash: &str,
        captured: bool,
    ) -> Result<Option<Self>, &'static str> {
        if self.name.trim() != self.name
            || !playable_name(category, &self.name)
            || digest(self.name.as_bytes()) != hash
        {
            return Err("inconsistent generated topic");
        }
        let archived = Self::archived(category, hash, &self.name, self.place_kind, captured)?;
        Ok((!archived).then_some(self))
    }
}
