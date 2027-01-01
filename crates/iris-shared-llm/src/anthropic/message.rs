use serde_json::{Map, Value};
use thiserror::Error;

use super::error::Error;
use crate::ErrorKind;
use crate::sse::named::Event;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Message {
    pub model: String,
    pub content: Vec<Block>,
    pub stop_reason: String,
    pub stop_details: Value,
    pub usage: Usage,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    pub input: i64,
    pub output: i64,
    pub cache_read: Option<i64>,
    pub cache_creation: Option<i64>,
    pub web_search_requests: i64,
    pub thinking: Option<i64>,
    pub input_reported: bool,
    pub output_reported: bool,
}

impl Usage {
    pub fn total_input(&self) -> i64 {
        self.input
            .saturating_add(self.cache_read.unwrap_or_default())
            .saturating_add(self.cache_creation.unwrap_or_default())
    }

    pub fn normalized(&self) -> crate::Usage {
        crate::Usage {
            input: self.input_reported.then(|| self.total_input()),
            output: self.output_reported.then_some(self.output),
            cached_input: self.cache_read,
            cache_write: self.cache_creation,
            reasoning_output: self.thinking,
            ..crate::Usage::default()
        }
    }

    fn update(&mut self, usage: &Map<String, Value>) {
        if let Some(output) = integer(usage, "output_tokens") {
            self.output = output;
            self.output_reported = true;
        }
        if let Some(input) = integer(usage, "input_tokens") {
            self.input = input;
            self.input_reported = true;
        }
        if let Some(value) = integer(usage, "cache_creation_input_tokens") {
            self.cache_creation = Some(value);
        }
        if let Some(value) = integer(usage, "cache_read_input_tokens") {
            self.cache_read = Some(value);
        }
        if let Some(server) = object(usage, "server_tool_use") {
            self.web_search_requests = integer(server, "web_search_requests").unwrap_or_default();
        }
        if let Some(details) = object(usage, "output_tokens_details") {
            self.thinking = integer(details, "thinking_tokens");
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Block {
    pub kind: String,
    pub raw: Map<String, Value>,
    text: String,
    thinking: String,
    signature: String,
    input: Option<String>,
    citations: Vec<Option<Value>>,
    dirty: bool,
}

impl Block {
    fn decode(raw: Map<String, Value>) -> Self {
        Self {
            kind: text_of(&raw, "type").to_owned(),
            text: text_of(&raw, "text").to_owned(),
            thinking: text_of(&raw, "thinking").to_owned(),
            signature: text_of(&raw, "signature").to_owned(),
            input: raw
                .get("input")
                .filter(|input| !input.is_null())
                .map(Value::to_string),
            citations: raw
                .get("citations")
                .and_then(Value::as_array)
                .map_or_else(Vec::new, |citations| {
                    citations.iter().cloned().map(Some).collect()
                }),
            raw,
            dirty: false,
        }
    }

    fn refresh(&mut self) {
        if !std::mem::take(&mut self.dirty) {
            return;
        }
        for (name, value) in [
            ("text", &self.text),
            ("thinking", &self.thinking),
            ("signature", &self.signature),
        ] {
            if !value.is_empty() {
                self.raw
                    .insert(name.to_owned(), Value::String(value.clone()));
            }
        }
        if let Some(input) = &self.input {
            match serde_json::from_str::<Value>(input) {
                Ok(value) => {
                    self.raw.insert("input".to_owned(), value);
                }
                Err(_) if !input.is_empty() => {
                    self.input = Some("{}".to_owned());
                    self.dirty = true;
                }
                Err(_) => {}
            }
        }
        if !self.citations.is_empty() {
            let citations = self.citations.iter().flatten().cloned().collect();
            self.raw
                .insert("citations".to_owned(), Value::Array(citations));
        }
    }

    fn delta(&mut self, delta: &Map<String, Value>) {
        match text_of(delta, "type") {
            "text_delta" => self.text.push_str(text_of(delta, "text")),
            "input_json_delta" => self.append_input(text_of(delta, "partial_json")),
            "thinking_delta" => self.thinking.push_str(text_of(delta, "thinking")),
            "signature_delta" => self.signature.push_str(text_of(delta, "signature")),
            "citations_delta" => self.citations.push(delta.get("citation").cloned()),
            _ => return,
        }
        self.dirty = true;
    }

    fn append_input(&mut self, partial: &str) {
        if partial.is_empty() {
            return;
        }
        match &mut self.input {
            Some(input) if input != "{}" => input.push_str(partial),
            slot => *slot = Some(partial.to_owned()),
        }
    }
}

pub fn text_of<'a>(members: &'a Map<String, Value>, name: &str) -> &'a str {
    members
        .get(name)
        .and_then(Value::as_str)
        .unwrap_or_default()
}

fn integer(members: &Map<String, Value>, name: &str) -> Option<i64> {
    members.get(name).and_then(lenient_integer)
}

pub fn lenient_integer(value: &Value) -> Option<i64> {
    match value {
        Value::Number(number) => number
            .as_i64()
            .or_else(|| number.as_f64().and_then(crate::de::truncate_i64)),
        Value::String(text) => text
            .parse()
            .ok()
            .or_else(|| text.parse().ok().and_then(crate::de::truncate_i64)),
        _ => None,
    }
}

fn object<'a>(members: &'a Map<String, Value>, name: &str) -> Option<&'a Map<String, Value>> {
    members.get(name).and_then(Value::as_object)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
pub enum AccumulateError {
    #[error("content block started out of order")]
    BlockOrder,
    #[error("content block index is out of range")]
    BlockIndex,
}

impl AccumulateError {
    pub const fn kind(&self) -> ErrorKind {
        ErrorKind::InvalidResponse
    }
}

pub fn decode_event(event: &Event) -> Result<Option<Map<String, Value>>, Error> {
    match event.event_type.as_slice() {
        b"" | b"ping" => return Ok(None),
        b"error" => return Err(Error::Provider),
        _ if event.data.is_empty() => return Ok(None),
        _ => {}
    }
    match serde_json::from_slice(&event.data).map_err(|_| Error::InvalidResponse)? {
        Value::Object(event) => Ok(Some(event)),
        _ => Ok(None),
    }
}

impl Message {
    pub fn visible_text(&self) -> String {
        self.content
            .iter()
            .filter(|block| block.kind == "text")
            .map(|block| text_of(&block.raw, "text"))
            .collect()
    }

    pub fn validate(&self, text: &str) -> Result<(), Error> {
        match self.stop_reason.as_str() {
            "refusal" => Err(Error::Refused),
            "max_tokens" | "model_context_window_exceeded" => Err(Error::Limit),
            "end_turn" if text.trim().is_empty() => Err(Error::EmptyText),
            "end_turn" => Ok(()),
            _ => Err(Error::Incomplete),
        }
    }

    pub fn accumulate(&mut self, event: &mut Map<String, Value>) -> Result<(), AccumulateError> {
        match text_of(event, "type") {
            "message_start" => *self = decode_message(take_object(event.remove("message"))),
            "message_delta" => self.apply_delta(event),
            "content_block_start" => self.start_block(event)?,
            "content_block_delta" => {
                let index = self.block_index(event)?;
                if let Some(delta) = object(event, "delta") {
                    self.content[index].delta(delta);
                }
            }
            "content_block_stop" => {
                let index = self.block_index(event)?;
                self.content[index].refresh();
            }
            "message_stop" => self.content.iter_mut().for_each(Block::refresh),
            _ => {}
        }
        Ok(())
    }

    fn apply_delta(&mut self, event: &Map<String, Value>) {
        let empty = Map::new();
        let delta = object(event, "delta").unwrap_or(&empty);
        text_of(delta, "stop_reason").clone_into(&mut self.stop_reason);
        self.stop_details = delta.get("stop_details").cloned().unwrap_or_default();
        if let Some(usage) = object(event, "usage") {
            self.usage.update(usage);
        }
    }

    fn start_block(&mut self, event: &mut Map<String, Value>) -> Result<(), AccumulateError> {
        if integer(event, "index").unwrap_or_default()
            != i64::try_from(self.content.len()).unwrap_or(i64::MAX)
        {
            return Err(AccumulateError::BlockOrder);
        }
        let raw = take_object(event.remove("content_block"));
        self.content.push(Block::decode(raw));
        Ok(())
    }

    fn block_index(&self, event: &Map<String, Value>) -> Result<usize, AccumulateError> {
        integer(event, "index")
            .unwrap_or_default()
            .try_into()
            .ok()
            .filter(|index| *index < self.content.len())
            .ok_or(AccumulateError::BlockIndex)
    }
}

fn take_object(value: Option<Value>) -> Map<String, Value> {
    match value {
        Some(Value::Object(map)) => map,
        _ => Map::new(),
    }
}

pub(super) fn decode_message(mut message: Map<String, Value>) -> Message {
    let mut usage = Usage::default();
    if let Some(fields) = object(&message, "usage") {
        usage.update(fields);
    }
    let content = match message.remove("content") {
        Some(Value::Array(blocks)) => blocks
            .into_iter()
            .map(|block| Block::decode(take_object(Some(block))))
            .collect(),
        _ => Vec::new(),
    };
    Message {
        model: text_of(&message, "model").to_owned(),
        content,
        stop_reason: text_of(&message, "stop_reason").to_owned(),
        stop_details: message.remove("stop_details").unwrap_or_default(),
        usage,
    }
}
