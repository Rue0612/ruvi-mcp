//! `Content-Length` framing of JSON-RPC messages, the same as LSP, used on the
//! plugin's stdin and stdout.

use std::io;

use serde_json::Value;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// Largest message accepted, in bytes; Ruvi's `plugin_host.max_message_len`
/// default.
pub const MAX_MESSAGE_LEN: usize = 8 * 1024 * 1024;
/// Largest single header line accepted, in bytes.
pub const MAX_HEADER_LINE_LEN: usize = 8 * 1024;
/// Maximum number of header lines accepted before the message body.
pub const MAX_HEADER_LINES: usize = 32;

const CONTENT_LENGTH: &str = "content-length:";

/// Reads one message. Answers `None` at end of input before a header starts.
pub async fn read_message<R: AsyncBufRead + Unpin>(reader: &mut R) -> io::Result<Option<Value>> {
    let mut length = None;
    let mut saw_header = false;
    let mut header_lines = 0usize;
    let mut buf = Vec::new();
    loop {
        buf.clear();
        let read = (&mut *reader)
            .take((MAX_HEADER_LINE_LEN + 1) as u64)
            .read_until(b'\n', &mut buf)
            .await?;
        if read == 0 {
            return if !saw_header && length.is_none() {
                Ok(None)
            } else {
                Err(invalid("input ended inside a header"))
            };
        }
        if buf.len() > MAX_HEADER_LINE_LEN {
            return Err(invalid("header line larger than the limit"));
        }
        let line = std::str::from_utf8(&buf).map_err(|_| invalid("non-UTF-8 header"))?;
        let header = line.trim_end_matches(['\r', '\n']);
        if header.is_empty() {
            if length.is_some() {
                break;
            }
            header_lines += 1;
            if header_lines > MAX_HEADER_LINES {
                return Err(invalid("too many header lines"));
            }
            continue;
        }
        saw_header = true;
        header_lines += 1;
        if header_lines > MAX_HEADER_LINES {
            return Err(invalid("too many header lines"));
        }
        if let Some(parsed) = parse_content_length(header)? {
            if length.is_some() {
                return Err(invalid("duplicate Content-Length"));
            }
            length = Some(parsed);
        }
    }
    let Some(length) = length else {
        return Err(invalid("missing Content-Length"));
    };
    if length > MAX_MESSAGE_LEN {
        return Err(invalid("message larger than the limit"));
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).await?;
    serde_json::from_slice(&body)
        .map(Some)
        .map_err(io::Error::from)
}

fn parse_content_length(header: &str) -> io::Result<Option<usize>> {
    let bytes = header.as_bytes();
    if bytes.len() < CONTENT_LENGTH.len()
        || !bytes[..CONTENT_LENGTH.len()].eq_ignore_ascii_case(CONTENT_LENGTH.as_bytes())
    {
        return Ok(None);
    }
    let value = header[CONTENT_LENGTH.len()..].trim();
    if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
        return Err(invalid("bad Content-Length"));
    }
    value
        .parse::<usize>()
        .map(Some)
        .map_err(|_| invalid("bad Content-Length"))
}

/// Writes one message, header and body in one call.
pub async fn write_message<W: AsyncWrite + Unpin>(
    writer: &mut W,
    message: &Value,
) -> io::Result<()> {
    let body = serde_json::to_vec(message)?;
    let mut frame = format!("Content-Length: {}\r\n\r\n", body.len()).into_bytes();
    frame.extend_from_slice(&body);
    writer.write_all(&frame).await?;
    writer.flush().await
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
#[path = "framing_tests.rs"]
mod tests;
