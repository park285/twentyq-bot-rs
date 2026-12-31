use serde::de::DeserializeOwned;
use serde_json::Value;

use super::{failure_code, parse};
use crate::ErrorKind;
use crate::sse::named::Event;

pub const OUTPUT_TEXT_DELTA: &str = "response.output_text.delta";
pub const RESPONSE_COMPLETED: &str = "response.completed";
const BARE_ERROR: &str = "error";
const FAILURE_TYPES: [&str; 4] = [
    BARE_ERROR,
    "response.error",
    "response.failed",
    "response.incomplete",
];

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid Responses stream event")]
    Event,
    #[error("unexpected Responses stream event order")]
    Order,
    #[error("invalid Responses text delta")]
    Delta,
    #[error("Responses stream failed: {reason}")]
    Failed { kind: ErrorKind, reason: String },
}

impl Error {
    pub const fn kind(&self) -> ErrorKind {
        match self {
            Self::Event | Self::Order | Self::Delta => ErrorKind::InvalidResponse,
            Self::Failed { kind, .. } => *kind,
        }
    }
}

#[derive(Debug)]
pub struct EnvelopeView<'a> {
    pub kind: Option<&'a str>,
    pub delta: Option<&'a Value>,
    pub error: Option<&'a Value>,
}

pub trait Handler {
    type Packet: DeserializeOwned;
    type Error: From<Error>;
    const EVENTS: &'static [&'static str];

    fn view(packet: &Self::Packet) -> EnvelopeView<'_>;
    fn handle(&mut self, kind: &str, packet: Self::Packet) -> Result<bool, Self::Error>;
    fn failure(&mut self, payload: &[u8], code: Option<&str>);
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Order {
    terminal: bool,
    done: bool,
}

impl Order {
    pub const fn terminal(self) -> bool {
        self.terminal
    }

    pub fn dispatch<H: Handler>(&mut self, event: &Event, handler: &mut H) -> Result<(), H::Error> {
        let header = std::str::from_utf8(&event.event_type).map(str::trim);
        if std::str::from_utf8(&event.data).map(str::trim) == Ok("[DONE]") {
            if header != Ok("") || !self.terminal || self.done {
                return Err(Error::Order.into());
            }
            self.done = true;
            return Ok(());
        }
        if self.terminal {
            return Err(Error::Order.into());
        }
        let header = header.ok();
        let payload = &event.data;
        if let Some(name) = header.filter(|name| FAILURE_TYPES.contains(name)) {
            return Err(fail(handler, name, payload).into());
        }
        let packet = parse::<H::Packet>(payload).ok_or(Error::Event)?;
        let view = H::view(&packet);
        let kind = view.kind.unwrap_or_default().trim();
        if kind.is_empty() {
            return if matches!(view.error, Some(Value::Object(_))) {
                Err(fail(handler, BARE_ERROR, payload).into())
            } else {
                Err(Error::Event.into())
            };
        }
        if header.is_none_or(|name| !name.is_empty() && name != kind) {
            return Err(Error::Event.into());
        }
        if FAILURE_TYPES.contains(&kind) {
            return Err(fail(handler, kind, payload).into());
        }
        if let Some(&name) = H::EVENTS.iter().find(|&&name| name == kind) {
            self.terminal = handler.handle(name, packet)?;
        }
        Ok(())
    }
}

fn fail(handler: &mut impl Handler, kind: &str, payload: &[u8]) -> Error {
    let code = failure_code(payload);
    handler.failure(payload, code.as_deref());
    let fallback = if kind == "response.incomplete" {
        ErrorKind::Incomplete
    } else {
        ErrorKind::Provider
    };
    Error::Failed {
        kind: super::rejection(code.as_deref())
            .as_ref()
            .map_or(fallback, super::Error::kind),
        reason: code.map_or_else(|| kind.to_owned(), |code| format!("{kind} ({code})")),
    }
}

pub fn delta_text<'a>(view: &EnvelopeView<'a>) -> Result<&'a str, Error> {
    if view.kind != Some(OUTPUT_TEXT_DELTA) {
        return Err(Error::Delta);
    }
    match view.delta {
        None => Ok(""),
        Some(Value::String(delta)) => Ok(delta),
        Some(_) => Err(Error::Delta),
    }
}
