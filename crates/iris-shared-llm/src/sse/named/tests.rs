use std::num::NonZeroUsize;

use super::{Decoder, Error, Event, Limits};

fn limits(event_bytes: usize, type_bytes: usize, data_lines: usize) -> Limits {
    let limit = |value| NonZeroUsize::new(value).unwrap();
    Limits::new(limit(event_bytes), limit(type_bytes), limit(data_lines))
}

fn test_limits() -> Limits {
    limits(64, 16, 4)
}

fn event(event_type: &str, data: &str) -> Event {
    Event {
        event_type: event_type.as_bytes().to_vec(),
        data: data.as_bytes().to_vec(),
    }
}

fn decode_chunks(chunks: &[&[u8]], limits: Limits) -> (Vec<Event>, Option<Error>) {
    let mut decoder = Decoder::new(limits);
    let mut events = Vec::new();
    for (index, chunk) in chunks.iter().enumerate() {
        decoder.feed(chunk);
        if index + 1 == chunks.len() {
            decoder.finish();
        }
        loop {
            match decoder.next_event() {
                Ok(Some(event)) => events.push(event),
                Ok(None) => break,
                Err(error) => return (events, Some(error)),
            }
        }
    }
    (events, None)
}

fn decode(stream: &[u8], limits: Limits) -> (Vec<Event>, Option<Error>) {
    decode_chunks(&[stream], limits)
}

const FRAMED: &str = ": keep-alive\r\nevent: message_start\r\ndata: {\"a\":1}\r\nid: 7\r\nretry: 10\r\n\r\nevent: only-type\n\ndata:first\ndata:  second\ndata\n\ndata: trailing";

#[test]
fn frames_named_and_unnamed_events() {
    let (events, error) = decode(FRAMED.as_bytes(), test_limits());
    assert_eq!(error, None);
    let want = vec![
        event("message_start", "{\"a\":1}"),
        event("", "first\n second\n"),
        event("", "trailing"),
    ];
    assert_eq!(events, want);
}

#[test]
fn every_chunk_boundary_yields_the_same_events() {
    let stream = FRAMED.as_bytes();
    let (whole, _) = decode(stream, test_limits());
    for split in 0..=stream.len() {
        let parts: [&[u8]; 2] = stream.split_at(split).into();
        assert_eq!(
            decode_chunks(&parts, test_limits()),
            (whole.clone(), None),
            "{split}"
        );
    }
    let bytes: Vec<&[u8]> = stream.chunks(1).collect();
    assert_eq!(decode_chunks(&bytes, test_limits()), (whole, None));
}

#[test]
fn delivers_one_event_at_a_time() {
    let mut decoder = Decoder::new(test_limits());
    decoder.feed(b"data: 1\n\ndata: 2\n\n");
    assert_eq!(decoder.next_event(), Ok(Some(event("", "1"))));
    assert_eq!(decoder.next_event(), Ok(Some(event("", "2"))));
    assert_eq!(decoder.next_event(), Ok(None));
}

#[test]
fn rejects_oversized_events() {
    let cases = [
        (format!("event: {}\n", "x".repeat(17)), Error::EventType(16)),
        (
            format!("data: {}\ndata: {}\n", "x".repeat(40), "x".repeat(24)),
            Error::Data(64),
        ),
        ("data: x\n".repeat(5), Error::DataLines(4)),
        (format!("data: {}\n", "x".repeat(64)), Error::Line(64)),
    ];
    for (stream, want) in cases {
        let (events, error) = decode(stream.as_bytes(), test_limits());
        assert_eq!(events, Vec::new());
        assert_eq!(error, Some(want));
        let text = want.to_string();
        assert!(
            text.starts_with("sse: ") && text.ends_with(": sse: event exceeds limit"),
            "{text}"
        );
    }
}

#[test]
fn accepts_data_at_the_byte_limit() {
    let stream = format!("data: {}\ndata: {}\n\n", "x".repeat(63), "y".repeat(64));
    let (events, error) = decode(stream.as_bytes(), limits(128, 16, 4));
    assert_eq!(error, None);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].data.len(), 128);
}

#[test]
fn line_limit_counts_bytes_before_the_newline() {
    let accepted = format!("data: {}\n\n", "x".repeat(57));
    assert_eq!(decode(accepted.as_bytes(), test_limits()).1, None);
    let unterminated = format!("data: {}", "x".repeat(57));
    assert_eq!(decode(unterminated.as_bytes(), test_limits()).1, None);
    let at_limit = format!("data: {}", "x".repeat(58));
    assert_eq!(
        decode(at_limit.as_bytes(), test_limits()).1,
        Some(Error::Line(64))
    );
}

#[test]
fn only_line_feed_terminates_lines() {
    let (events, _) = decode(b"data: a\r\rdata: b\r\r\n\n", test_limits());
    assert_eq!(events, vec![event("", "a\r\rdata: b\r")]);
    let (events, _) = decode(b"data: a\n\r", test_limits());
    assert_eq!(events, vec![event("", "a")]);
}

#[test]
fn keeps_raw_bytes_and_ignores_unknown_fields() {
    let (events, error) = decode(b"DATA: x\ndata : y\n data: z\ndata:\xff\n\n", test_limits());
    assert_eq!(error, None);
    assert_eq!(
        events,
        vec![Event {
            event_type: Vec::new(),
            data: vec![0xff]
        }]
    );
}

#[test]
fn stops_after_an_error_or_the_end() {
    let mut decoder = Decoder::new(limits(8, 4, 4));
    decoder.feed(b"data: 123456789\n\ndata: 1\n\n");
    assert_eq!(decoder.next_event(), Err(Error::Line(8)));
    assert_eq!(decoder.next_event(), Ok(None));
    let mut decoder = Decoder::new(test_limits());
    decoder.feed(b"data: 1");
    decoder.finish();
    decoder.feed(b"\n\ndata: 2\n\n");
    assert_eq!(decoder.next_event(), Ok(Some(event("", "1"))));
    assert_eq!(decoder.next_event(), Ok(None));
}
