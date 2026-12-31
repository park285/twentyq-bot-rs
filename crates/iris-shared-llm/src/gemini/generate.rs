use serde::Deserialize;
use serde_json::{Map, Value};

use super::{ApiError, DecodeError, object};
use crate::de::{Object, int32, nullable, optional_int32};
use crate::sse::Event;

#[cfg(test)]
mod tests;

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Chunk {
    #[serde(deserialize_with = "nullable")]
    pub candidates: Vec<Option<Candidate>>,
    #[serde(deserialize_with = "nullable")]
    pub model_version: String,
    pub prompt_feedback: Option<PromptFeedback>,
    pub usage_metadata: Option<UsageMetadata>,
    error: Option<Object<ApiError>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Candidate {
    pub content: Option<Content>,
    #[serde(deserialize_with = "nullable")]
    pub finish_reason: String,
    #[serde(deserialize_with = "nullable")]
    pub continuation_token: String,
    pub grounding_metadata: Option<GroundingMetadata>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Content {
    #[serde(deserialize_with = "nullable")]
    pub parts: Vec<Option<Part>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Part {
    #[serde(deserialize_with = "nullable")]
    pub text: String,
    #[serde(deserialize_with = "nullable")]
    pub thought: bool,
    pub inline_data: Option<InlineData>,
    pub tool_call: Option<ToolCall>,
    pub tool_response: Option<ToolResponse>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct InlineData {
    #[serde(deserialize_with = "nullable")]
    pub mime_type: String,
    #[serde(deserialize_with = "nullable")]
    pub data: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ToolCall {
    #[serde(deserialize_with = "nullable")]
    pub tool_type: String,
    #[serde(deserialize_with = "nullable")]
    pub args: Map<String, Value>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ToolResponse {
    #[serde(deserialize_with = "nullable")]
    pub tool_type: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct GroundingMetadata {
    #[serde(deserialize_with = "nullable")]
    pub web_search_queries: Vec<Option<String>>,
    #[serde(deserialize_with = "nullable")]
    pub image_search_queries: Vec<Option<String>>,
    #[serde(deserialize_with = "nullable")]
    pub grounding_chunks: Vec<Option<GroundingChunk>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct GroundingChunk {
    pub web: Option<Web>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Web {
    #[serde(deserialize_with = "nullable")]
    pub title: String,
    #[serde(deserialize_with = "nullable")]
    pub uri: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PromptFeedback {
    #[serde(deserialize_with = "nullable")]
    pub block_reason: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct UsageMetadata {
    #[serde(deserialize_with = "optional_int32")]
    pub prompt_token_count: Option<i32>,
    #[serde(deserialize_with = "optional_int32")]
    pub candidates_token_count: Option<i32>,
    #[serde(deserialize_with = "optional_int32")]
    pub total_token_count: Option<i32>,
    #[serde(deserialize_with = "optional_int32")]
    pub cached_content_token_count: Option<i32>,
    #[serde(deserialize_with = "optional_int32")]
    pub thoughts_token_count: Option<i32>,
    #[serde(deserialize_with = "optional_int32")]
    pub tool_use_prompt_token_count: Option<i32>,
    #[serde(deserialize_with = "nullable")]
    pub prompt_tokens_details: Vec<Option<ModalityCount>>,
    #[serde(deserialize_with = "nullable")]
    pub candidates_tokens_details: Vec<Option<ModalityCount>>,
    #[serde(deserialize_with = "nullable")]
    pub tool_use_prompt_tokens_details: Vec<Option<ModalityCount>>,
    #[serde(deserialize_with = "nullable")]
    pub traffic_type: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ModalityCount {
    #[serde(deserialize_with = "nullable")]
    pub modality: String,
    #[serde(deserialize_with = "int32")]
    pub token_count: i32,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TokenCount {
    #[serde(deserialize_with = "int32")]
    pub total_tokens: i32,
}

impl Chunk {
    pub fn from_json(raw: &[u8]) -> Result<Option<Self>, DecodeError> {
        let Some(mut chunk) = object::<Self>(raw)? else {
            return Ok(None);
        };
        match chunk.error.take() {
            Some(Object(error)) => Err(DecodeError::Api(error)),
            None => Ok(Some(chunk)),
        }
    }

    pub fn from_event(event: Event<'_>) -> Result<Option<Self>, DecodeError> {
        let data = event.data().map_err(|_| {
            ApiError::from_body(event.block()).map_or(DecodeError::Field, DecodeError::Api)
        })?;
        data.filter(|data| !data.is_empty())
            .map_or(Ok(None), |data| Self::from_json(&data))
    }
}

impl TokenCount {
    pub fn from_json(raw: &[u8]) -> Result<Option<Self>, DecodeError> {
        object(raw)
    }
}

impl UsageMetadata {
    pub fn merge_counts(&mut self, next: &Self) {
        for (current, reported) in [
            (&mut self.prompt_token_count, next.prompt_token_count),
            (
                &mut self.candidates_token_count,
                next.candidates_token_count,
            ),
            (&mut self.total_token_count, next.total_token_count),
            (
                &mut self.cached_content_token_count,
                next.cached_content_token_count,
            ),
            (&mut self.thoughts_token_count, next.thoughts_token_count),
            (
                &mut self.tool_use_prompt_token_count,
                next.tool_use_prompt_token_count,
            ),
        ] {
            if let Some(count) = reported {
                *current = Some(count);
            }
        }
        if next.total_token_count.is_none()
            && self
                .total_token_count
                .is_some_and(|total| i64::from(total) < self.component_total())
        {
            self.total_token_count = None;
        }
    }

    pub fn component_total(&self) -> i64 {
        [
            self.prompt_token_count,
            self.candidates_token_count,
            self.thoughts_token_count,
            self.tool_use_prompt_token_count,
        ]
        .into_iter()
        .flatten()
        .map(i64::from)
        .sum()
    }

    pub fn usage(&self) -> crate::Usage {
        crate::Usage {
            input: self.prompt_token_count.map(i64::from),
            output: self.candidates_token_count.map(i64::from),
            total: self.total_token_count.map(i64::from),
            cached_input: self.cached_content_token_count.map(i64::from),
            cache_write: None,
            reasoning_output: self.thoughts_token_count.map(i64::from),
            tool_use_input: self.tool_use_prompt_token_count.map(i64::from),
        }
    }
}
