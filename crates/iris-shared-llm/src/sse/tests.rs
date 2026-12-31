use super::{Decoder, Event, LimitError, Limits, UnknownField};

const ROOMY: Limits = Limits {
    event_bytes: 1 << 10,
    stream_bytes: 1 << 12,
};

fn data(event: Event<'_>) -> Option<String> {
    event
        .data()
        .expect("known fields")
        .map(|data| String::from_utf8(data.into_owned()).expect("utf-8"))
}

fn drain(decoder: &mut Decoder, seen: &mut Vec<Option<String>>) {
    while let Some(event) = decoder.next_event().expect("within limits") {
        seen.push(data(event));
    }
}

fn read(stream: &[u8], chunk: usize) -> Vec<Option<String>> {
    let mut decoder = Decoder::new(ROOMY);
    let mut seen = Vec::new();
    for bytes in stream.chunks(chunk) {
        decoder.feed(bytes).expect("within limits");
        drain(&mut decoder, &mut seen);
    }
    decoder.finish();
    drain(&mut decoder, &mut seen);
    seen
}

#[test]
fn events_are_the_same_however_the_body_is_split() {
    let stream = "data: 첫째\r\n\r\ndata: a\ndata:b\n\n: ping\n\nevent: message\nid: 1\nretry: 5\ndata: c\n\r\ndata: 끝\r\n\n";
    let expected =
        ["첫째", "a\nb", "", "c", "끝"].map(|text| (!text.is_empty()).then(|| text.to_owned()));
    for chunk in 1..=stream.len() {
        assert_eq!(read(stream.as_bytes(), chunk), expected, "chunk {chunk}");
    }
}

#[test]
fn an_empty_data_line_still_carries_data() {
    let stream = b"data:\n\ndata: \r\n\r\ndata\n\ndata:\ndata:\n\ndata: a\n\n";
    let expected = ["", "", "", "\n", "a"].map(|data| Some(data.to_owned()));
    assert_eq!(read(stream, stream.len()), expected);
}

#[test]
fn an_unterminated_tail_is_only_an_event_after_the_body_ends() {
    let mut decoder = Decoder::new(ROOMY);
    decoder.feed(b"data: tail\r\n").expect("feed");
    assert!(decoder.next_event().expect("open").is_none());
    decoder.finish();
    let tail = decoder.next_event().expect("closed").expect("tail");
    assert_eq!(data(tail).as_deref(), Some("tail"));
    assert!(decoder.next_event().expect("drained").is_none());
}

#[test]
fn an_unframed_body_keeps_its_bytes_for_the_caller() {
    let body = br#"{"error":{"code":429}}"#;
    let mut decoder = Decoder::new(ROOMY);
    decoder.feed(body).expect("feed");
    decoder.finish();
    let event = decoder.next_event().expect("limits").expect("event");
    assert_eq!(event.data(), Err(UnknownField));
    assert_eq!(event.block(), body);
}

#[test]
fn the_stream_limit_counts_every_byte_received() {
    let limits = Limits {
        event_bytes: 16,
        stream_bytes: 24,
    };
    let mut decoder = Decoder::new(limits);
    for _ in 0..2 {
        decoder.feed(b"data: aaaa\n\n").expect("feed");
        assert!(decoder.next_event().expect("event").is_some());
    }
    assert_eq!(decoder.feed(b"\n"), Err(LimitError::Stream(24)));
}

#[test]
fn the_event_limit_covers_open_closed_and_trailing_events() {
    let limits = Limits {
        event_bytes: 10,
        stream_bytes: 1 << 10,
    };
    let refused = |body: &[u8], finish: bool| {
        let mut decoder = Decoder::new(limits);
        decoder.feed(body).expect("feed");
        if finish {
            decoder.finish();
        }
        decoder.next_event().err()
    };
    assert_eq!(refused(b"data: aaaa\n\n", false), None);
    assert_eq!(refused(b"data: aaaa", true), None);
    for (body, finish) in [
        (&b"data: aaaaa\n\n"[..], false),
        (b"data: aaaaa", false),
        (b"data: aaaaa", true),
    ] {
        assert_eq!(refused(body, finish), Some(LimitError::Event(10)));
    }
}

#[test]
fn delimiters_split_at_the_event_limit_never_count_as_content() {
    for ending in ["\n\n", "\r\n\r\n", "\n\r\n", "\r\n\n"] {
        let body = format!("data: {{}}{ending}data: ok{ending}");
        for split in 0..=body.len() {
            let mut decoder = Decoder::new(Limits {
                event_bytes: 8,
                stream_bytes: body.len(),
            });
            let mut seen = Vec::new();
            for chunk in [&body.as_bytes()[..split], &body.as_bytes()[split..]] {
                decoder.feed(chunk).unwrap();
                drain(&mut decoder, &mut seen);
            }
            assert_eq!(
                seen,
                [Some("{}".to_owned()), Some("ok".to_owned())],
                "{ending:?} {split}"
            );
        }
    }
}

#[test]
fn raw_blocks_keep_the_final_cr_but_only_content_counts_toward_the_limit() {
    for (body, block, value, limit) in [
        ("data: a\r\r\n\r\n", "data: a\r\r", "a\r", 8),
        ("data: \r\r\n\r\n", "data: \r\r", "\r", 7),
        ("data: a\r\n\n", "data: a\r", "a", 7),
        ("\r\ndata: a\n\r\n", "\r\ndata: a", "a", 9),
        ("\ndata: a\r\n\r\n", "\ndata: a\r", "a", 8),
    ] {
        for split in 0..=body.len() {
            let decode = |event_bytes| {
                let mut decoder = Decoder::new(Limits {
                    event_bytes,
                    stream_bytes: body.len(),
                });
                let (first, second) = body.as_bytes().split_at(split);
                decoder.feed(first)?;
                if !second.is_empty() {
                    assert!(decoder.next_event()?.is_none());
                    decoder.feed(second)?;
                }
                let event = decoder.next_event()?.expect("complete event");
                assert_eq!(event.block(), block.as_bytes());
                assert_eq!(data(event).as_deref(), Some(value));
                assert!(decoder.next_event()?.is_none());
                Ok(())
            };
            assert_eq!(decode(limit), Ok(()), "{body:?} {split}");
            assert_eq!(
                decode(limit - 1),
                Err(LimitError::Event(limit - 1)),
                "{body:?} {split}"
            );
        }
    }
}

#[test]
fn unfinished_delimiters_are_part_of_the_raw_block_at_eof() {
    for suffix in ["\r", "\n", "\r\n", "\n\r", "\r\n\r"] {
        let body = format!("data: {{}}{suffix}");
        for split in 0..=body.len() {
            for event_bytes in [8, body.len()] {
                let mut decoder = Decoder::new(Limits {
                    event_bytes,
                    stream_bytes: body.len(),
                });
                for chunk in [&body.as_bytes()[..split], &body.as_bytes()[split..]] {
                    decoder.feed(chunk).unwrap();
                    assert!(decoder.next_event().unwrap().is_none());
                }
                decoder.finish();
                let result = decoder.next_event();
                if event_bytes == 8 {
                    assert_eq!(result.unwrap_err(), LimitError::Event(8));
                } else {
                    let event = result.unwrap().expect("tail");
                    assert_eq!(event.block(), body.as_bytes());
                    assert_eq!(data(event).as_deref(), Some("{}"));
                }
            }
        }
    }
}

#[test]
fn incomplete_separator_is_counted_if_it_becomes_content() {
    for suffix in ["\r", "\n", "\r\n", "\n\r", "\r\n\r"] {
        let mut decoder = Decoder::new(Limits {
            event_bytes: 8,
            stream_bytes: 64,
        });
        decoder.feed(b"data: {}").unwrap();
        decoder.feed(suffix.as_bytes()).unwrap();
        assert!(decoder.next_event().unwrap().is_none());
        decoder.feed(b"x").unwrap();
        assert_eq!(decoder.next_event().unwrap_err(), LimitError::Event(8));
    }
}

#[test]
fn debug_output_never_holds_the_payload() {
    let mut decoder = Decoder::new(ROOMY);
    decoder.feed(b"data: private\n\n").expect("feed");
    assert!(!format!("{decoder:?}").contains("private"));
    let event = decoder.next_event().expect("limits").expect("event");
    assert_eq!(format!("{event:?}"), "Event(13 bytes)");
}
