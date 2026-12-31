use std::borrow::Cow;
use std::fmt;
use std::ops::Range;

pub mod named;

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub event_bytes: usize,
    pub stream_bytes: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum LimitError {
    #[error("event exceeds {0} bytes")]
    Event(usize),
    #[error("event stream exceeds {0} bytes")]
    Stream(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("event stream block has an unknown field")]
pub struct UnknownField;

#[derive(Default)]
struct Lines {
    bytes: Vec<u8>,
    cursor: usize,
    searched: usize,
}

impl Lines {
    const fn new() -> Self {
        Self {
            bytes: Vec::new(),
            cursor: 0,
            searched: 0,
        }
    }

    fn discard(&mut self, count: usize) {
        if count != 0 {
            self.bytes.drain(..count);
            self.cursor -= count;
            self.searched -= count;
        }
    }

    fn next_line(&mut self, limit: usize) -> Option<Range<usize>> {
        let end = self.bytes.len().min(self.cursor.saturating_add(limit));
        let Some(offset) = self.bytes[self.searched..end]
            .iter()
            .position(|byte| *byte == b'\n')
        else {
            self.searched = end;
            return None;
        };
        let newline = self.searched + offset;
        let line = self.cursor..newline;
        self.cursor = newline + 1;
        self.searched = self.cursor;
        Some(line)
    }
}

fn field(line: &[u8]) -> (&[u8], &[u8]) {
    let (name, value) = line.split_once(|byte| *byte == b':').unwrap_or((line, &[]));
    (name, value.trim_prefix(b" "))
}

pub struct Decoder {
    limits: Limits,
    lines: Lines,
    start: usize,
    received: usize,
    finished: bool,
}

impl fmt::Debug for Decoder {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Decoder")
            .field("limits", &self.limits)
            .field("received", &self.received)
            .field("finished", &self.finished)
            .finish_non_exhaustive()
    }
}

impl Decoder {
    pub const fn new(limits: Limits) -> Self {
        Self {
            limits,
            lines: Lines::new(),
            start: 0,
            received: 0,
            finished: false,
        }
    }

    pub fn feed(&mut self, chunk: &[u8]) -> Result<(), LimitError> {
        let limit = self.limits.stream_bytes;
        self.received = self
            .received
            .checked_add(chunk.len())
            .filter(|received| *received <= limit)
            .ok_or(LimitError::Stream(limit))?;
        self.lines.discard(self.start);
        self.start = 0;
        self.lines.bytes.extend_from_slice(chunk);
        Ok(())
    }

    pub const fn finish(&mut self) {
        self.finished = true;
    }

    pub fn next_event(&mut self) -> Result<Option<Event<'_>>, LimitError> {
        while let Some(line) = self.lines.next_line(usize::MAX) {
            if line.start > self.start
                && self.lines.bytes[line.clone()].trim_suffix(b"\r").is_empty()
            {
                return self.take(line.start - 1).map(Some);
            }
        }
        let end = self.lines.bytes.len();
        if self.finished && self.start < end {
            self.lines.cursor = end;
            return self.take(end).map(Some);
        }
        let pending = self.lines.bytes[self.start..].trim_suffix(b"\r");
        let content = pending
            .strip_suffix(b"\n")
            .map_or(pending, |line| line.trim_suffix(b"\r"));
        if content.len() > self.limits.event_bytes {
            return Err(LimitError::Event(self.limits.event_bytes));
        }
        Ok(None)
    }

    fn take(&mut self, end: usize) -> Result<Event<'_>, LimitError> {
        let block = &self.lines.bytes[self.start..end];
        let content = if end < self.lines.cursor {
            block.trim_suffix(b"\r")
        } else {
            block
        };
        if content.len() > self.limits.event_bytes {
            return Err(LimitError::Event(self.limits.event_bytes));
        }
        self.start = self.lines.cursor;
        Ok(Event(block))
    }
}

#[derive(Clone, Copy)]
pub struct Event<'a>(&'a [u8]);

impl fmt::Debug for Event<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "Event({} bytes)", self.0.len())
    }
}

impl<'a> Event<'a> {
    pub const fn block(self) -> &'a [u8] {
        self.0
    }

    pub fn data(self) -> Result<Option<Cow<'a, [u8]>>, UnknownField> {
        let mut data: Option<Cow<'a, [u8]>> = None;
        for line in self.0.split(|byte| *byte == b'\n') {
            let line = line.trim_suffix(b"\r");
            if line.is_empty() || line.starts_with(b":") {
                continue;
            }
            let (name, value) = field(line);
            match name {
                b"data" => append(&mut data, value),
                b"event" | b"id" | b"retry" => {}
                _ => return Err(UnknownField),
            }
        }
        Ok(data)
    }
}

fn append<'a>(data: &mut Option<Cow<'a, [u8]>>, line: &'a [u8]) {
    match data {
        None => *data = Some(Cow::Borrowed(line)),
        Some(joined) => {
            let joined = joined.to_mut();
            joined.push(b'\n');
            joined.extend_from_slice(line);
        }
    }
}
