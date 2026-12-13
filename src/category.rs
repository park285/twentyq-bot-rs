use std::str::FromStr;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    Organism,
    Food,
    Object,
    Place,
    Concept,
    Movie,
    IdiomProverb,
}

impl Category {
    pub const ALL: [Self; 7] = [
        Self::Organism,
        Self::Food,
        Self::Object,
        Self::Place,
        Self::Concept,
        Self::Movie,
        Self::IdiomProverb,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Organism => "생물",
            Self::Food => "음식",
            Self::Object => "사물",
            Self::Place => "장소",
            Self::Concept => "개념",
            Self::Movie => "영화",
            Self::IdiomProverb => "사자성어/속담",
        }
    }

    pub const fn key(self) -> &'static str {
        match self {
            Self::Organism => "organism",
            Self::Food => "food",
            Self::Object => "object",
            Self::Place => "place",
            Self::Concept => "concept",
            Self::Movie => "movie",
            Self::IdiomProverb => "idiom_proverb",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("unknown topic category")]
pub struct UnknownCategory;

impl FromStr for Category {
    type Err = UnknownCategory;

    fn from_str(input: &str) -> Result<Self, Self::Err> {
        let raw = input.trim();
        if raw == "일상 사물" {
            return Ok(Self::Object);
        }
        if matches!(
            raw,
            "사자성어" | "속담" | "속담·사자성어" | "속담/사자성어" | "사자성어 / 속담"
        ) || raw.eq_ignore_ascii_case("idiom/proverb")
        {
            return Ok(Self::IdiomProverb);
        }
        Self::ALL
            .into_iter()
            .find(|c| raw == c.label() || raw.eq_ignore_ascii_case(c.key()))
            .ok_or(UnknownCategory)
    }
}
