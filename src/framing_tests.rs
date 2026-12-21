//! Framing round trips and the limits Ruvi relies on.

use std::fmt::Write as _;

use serde_json::json;
use tokio::io::BufReader;

use super::*;

#[tokio::test]
async fn round_trip_keeps_the_message() {
    let message = json!({ "jsonrpc": "2.0", "id": 1, "method": "editor/state" });
    let mut bytes = Vec::new();
    write_message(&mut bytes, &message).await.unwrap();
    let mut reader = BufReader::new(bytes.as_slice());
    assert_eq!(read_message(&mut reader).await.unwrap(), Some(message));
    assert_eq!(
        read_message(&mut reader).await.unwrap(),
        None,
        "end of input is a clean stop"
    );
}

#[tokio::test]
async fn header_name_is_case_insensitive_and_other_headers_are_skipped() {
    let input = b"content-length: 2\r\nContent-Type: x\r\n\r\n{}";
    let mut reader = BufReader::new(&input[..]);
    assert_eq!(read_message(&mut reader).await.unwrap(), Some(json!({})));
}

#[tokio::test]
async fn multibyte_utf8_other_header_does_not_panic() {
    let input = "éééééééééé: x\r\nContent-Length: 2\r\n\r\n{}";
    let mut reader = BufReader::new(input.as_bytes());
    assert_eq!(read_message(&mut reader).await.unwrap(), Some(json!({})));
}

#[tokio::test]
async fn oversized_message_is_refused_before_reading_it() {
    let input = format!("Content-Length: {}\r\n\r\n", MAX_MESSAGE_LEN + 1);
    let mut reader = BufReader::new(input.as_bytes());
    let err = read_message(&mut reader).await.unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidData);
}

#[tokio::test]
async fn input_ending_inside_a_header_is_an_error() {
    let mut reader = BufReader::new(&b"Content-Length: 5\r\n"[..]);
    assert!(read_message(&mut reader).await.is_err());
}

#[tokio::test]
async fn oversized_header_line_is_refused() {
    let header = format!(
        "X-Pad: {}\r\nContent-Length: 2\r\n\r\n{{}}",
        "a".repeat(MAX_HEADER_LINE_LEN)
    );
    let mut reader = BufReader::new(header.as_bytes());
    let err = read_message(&mut reader).await.unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidData);
}

#[tokio::test]
async fn too_many_header_lines_are_refused() {
    let mut raw = String::new();
    for i in 0..MAX_HEADER_LINES {
        let _ = write!(raw, "X-H-{i}: v\r\n");
    }
    raw.push_str("Content-Length: 2\r\n\r\n{}");
    let mut reader = BufReader::new(raw.as_bytes());
    let err = read_message(&mut reader).await.unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidData);
}

#[tokio::test]
async fn too_many_leading_blank_lines_are_refused() {
    let raw = format!(
        "{}Content-Length: 2\r\n\r\n{{}}",
        "\r\n".repeat(MAX_HEADER_LINES + 1)
    );
    let mut reader = BufReader::new(raw.as_bytes());
    let err = read_message(&mut reader).await.unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidData);
}

#[tokio::test]
async fn max_header_lines_succeeds() {
    let mut raw = String::new();
    for i in 1..MAX_HEADER_LINES {
        let _ = write!(raw, "X-H-{i}: v\r\n");
    }
    raw.push_str("Content-Length: 2\r\n\r\n{}");
    let mut reader = BufReader::new(raw.as_bytes());
    assert_eq!(read_message(&mut reader).await.unwrap(), Some(json!({})));
}

#[tokio::test]
async fn non_digit_content_length_values_are_refused() {
    for raw in [
        "Content-Length: +2\r\n\r\n{}",
        "Content-Length: -2\r\n\r\n{}",
        "Content-Length: \r\n\r\n{}",
        "Content-Length: 2x\r\n\r\n{}",
    ] {
        let mut reader = BufReader::new(raw.as_bytes());
        let err = read_message(&mut reader).await.unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData, "accepted {raw:?}");
    }
}

#[tokio::test]
async fn duplicate_and_conflicting_content_length_headers_are_refused() {
    for raw in [
        "Content-Length: 2\r\nContent-Length: 2\r\n\r\n{}",
        "Content-Length: 2\r\nContent-Length: 4\r\n\r\n{}",
    ] {
        let mut reader = BufReader::new(raw.as_bytes());
        let err = read_message(&mut reader).await.unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData, "accepted {raw:?}");
    }
}
