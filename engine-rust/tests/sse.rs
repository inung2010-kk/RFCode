// SSE framing (src/sse.rs). Every stream is also fed cut at each byte and byte by byte.

use rf_engine::sse::{Sse, SseError, MAX_EVENT_BYTES};

fn all(chunks: &[&[u8]]) -> Result<Vec<String>, SseError> {
    let mut s = Sse::new();
    let mut out = vec![];
    for c in chunks {
        s.push(c, &mut out)?;
    }
    Ok(out)
}

fn every_split(stream: &[u8]) -> Result<Vec<String>, SseError> {
    let whole = all(&[stream]);
    for cut in 0..=stream.len() {
        assert_eq!(all(&[&stream[..cut], &stream[cut..]]), whole, "cut at {cut}");
    }
    let bytes: Vec<&[u8]> = stream.chunks(1).collect();
    assert_eq!(all(&bytes), whole, "byte by byte");
    whole
}

const S: &str =
    ": keep-alive\n\ndata: 안녕 🙂\n\nevent: x\nid: 7\nretry: 10\ndata:a\ndata:  b\n\nfoo\n\ndata\n\ndata: [DONE]\n\n";

fn want() -> Vec<String> {
    ["안녕 🙂", "a\n b", "", "[DONE]"].map(String::from).to_vec()
}

#[test]
fn events_survive_any_cut_including_inside_utf8() {
    assert_eq!(every_split(S.as_bytes()), Ok(want()));
}

#[test]
fn crlf_cr_and_a_cut_between_cr_and_lf_are_one_line_end() {
    assert_eq!(every_split(S.replace('\n', "\r\n").as_bytes()), Ok(want()));
    assert_eq!(every_split(S.replace('\n', "\r").as_bytes()), Ok(want()));
}

#[test]
fn bom_is_skipped_only_at_the_start_even_when_cut() {
    let s = "\u{feff}data: a\n\n";
    assert_eq!(every_split(s.as_bytes()), Ok(vec!["a".into()]));
    // Later it is part of the field name, so the line is not a data line.
    let later = "data: a\n\n\u{feff}data: b\n\n";
    assert_eq!(all(&[later.as_bytes()]), Ok(vec!["a".into()]));
}

#[test]
fn an_event_needs_its_blank_line() {
    assert_eq!(all(&[b"data: a\n"]), Ok(vec![]));
    assert_eq!(all(&[b"data: a"]), Ok(vec![]));
}

#[test]
fn data_that_is_not_utf8_is_refused() {
    assert_eq!(all(&[b"data: \xff\xfe\n\n"]), Err(SseError::NotUtf8));
}

#[test]
fn an_oversized_event_is_refused_before_it_ends() {
    let mut s = Sse::new();
    let mut out = vec![];
    s.push(b"data: ", &mut out).unwrap();
    let block = vec![b'a'; 64 * 1024];
    let refused = (0..MAX_EVENT_BYTES / block.len() + 2).find_map(|_| s.push(&block, &mut out).err());
    assert_eq!(refused, Some(SseError::EventTooLong));
    // Many data lines that add up are refused too; a line of exactly the limit (field name included) is not.
    let line = format!("data: {}\n", "b".repeat(1023));
    assert_eq!(all(&[line.repeat(MAX_EVENT_BYTES / 1024 + 1).as_bytes()]), Err(SseError::EventTooLong));
    // Data of exactly the limit passes, whole or cut right before the line end; one byte more does not.
    let exact = format!("data: {}\n\n", "c".repeat(MAX_EVENT_BYTES));
    let n = exact.len() - 2;
    for chunks in [vec![exact.as_bytes()], vec![&exact.as_bytes()[..n], &exact.as_bytes()[n..]]] {
        assert_eq!(all(&chunks).map(|v| v[0].len()), Ok(MAX_EVENT_BYTES));
    }
    let over = format!("data: {}\n\n", "c".repeat(MAX_EVENT_BYTES + 1));
    assert_eq!(all(&[over.as_bytes()]), Err(SseError::EventTooLong));
}
