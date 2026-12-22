//! Minimal HTTP/1.1 framing for the fake Docker API server.
//!
//! The server reads one request per connection and replies with either a
//! content-length body or the protocol upgrade a non-detached exec start
//! expects.

use std::fmt::Write as _;
use std::io;

use serde::Serialize;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;

/// One parsed request.
pub(super) struct Request {
    /// HTTP method.
    pub(super) method: String,
    /// Request target, including any query string.
    pub(super) target: String,
    /// Request body bytes.
    pub(super) body: Vec<u8>,
}

/// Reply sent in response to one request.
pub(super) enum Response {
    /// Ordinary HTTP response.
    Http(HttpReply),
    /// Protocol upgrade followed by the given payload bytes.
    Upgrade(Vec<u8>),
}

/// HTTP reply with a fixed status and optional content type.
#[derive(Debug)]
pub(super) struct HttpReply {
    status: &'static str,
    content_type: Option<&'static str>,
    body: Vec<u8>,
}

impl HttpReply {
    /// Build a JSON reply.
    pub(super) fn json(status: &'static str, value: &impl Serialize) -> Self {
        Self {
            status,
            content_type: Some("application/json"),
            body: serde_json::to_vec(value).expect("fake engine payload should serialize"),
        }
    }

    /// Build an empty reply.
    pub(super) const fn empty(status: &'static str) -> Self {
        Self {
            status,
            content_type: None,
            body: Vec::new(),
        }
    }

    /// Build a Docker-style error reply.
    pub(super) fn error(status: &'static str, message: &str) -> Self {
        Self::json(status, &json!({ "message": message }))
    }

    /// Build a plain-text reply.
    pub(super) fn text(status: &'static str, body: &str) -> Self {
        Self {
            status,
            content_type: Some("text/plain"),
            body: Vec::from(body.as_bytes()),
        }
    }
}

/// Read one request from `stream`.
pub(super) async fn read_request(stream: &mut UnixStream) -> io::Result<Request> {
    let mut buffer = Vec::new();
    let mut chunk = [0_u8; 4096];
    let header_end = read_headers(stream, &mut buffer, &mut chunk).await?;
    let (method, target, content_length) = parse_head(&buffer, header_end);
    let mut body = buffer.get(header_end..).unwrap_or_default().to_vec();
    read_body(stream, &mut body, content_length, &mut chunk).await?;
    body.truncate(content_length);
    Ok(Request {
        method,
        target,
        body,
    })
}

async fn read_headers(
    stream: &mut UnixStream,
    buffer: &mut Vec<u8>,
    chunk: &mut [u8],
) -> io::Result<usize> {
    loop {
        if let Some(position) = find_headers_end(buffer) {
            return Ok(position);
        }
        let read = stream.read(chunk).await?;
        if read == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "request ended before headers",
            ));
        }
        buffer.extend_from_slice(chunk.get(..read).unwrap_or_default());
    }
}

fn parse_head(buffer: &[u8], header_end: usize) -> (String, String, usize) {
    let header_text = String::from_utf8_lossy(buffer.get(..header_end).unwrap_or_default());
    let mut lines = header_text.split("\r\n");
    let mut request_line = lines.next().unwrap_or_default().split_whitespace();
    let method = String::from(request_line.next().unwrap_or_default());
    let target = String::from(request_line.next().unwrap_or_default());
    let content_length = lines.filter_map(parse_content_length).max().unwrap_or(0);
    (method, target, content_length)
}

async fn read_body(
    stream: &mut UnixStream,
    body: &mut Vec<u8>,
    content_length: usize,
    chunk: &mut [u8],
) -> io::Result<()> {
    while body.len() < content_length {
        let read = stream.read(chunk).await?;
        if read == 0 {
            break;
        }
        body.extend_from_slice(chunk.get(..read).unwrap_or_default());
    }
    Ok(())
}

/// Write `reply` to `stream` and close the connection.
pub(super) async fn write_response(stream: &mut UnixStream, response: Response) -> io::Result<()> {
    match response {
        Response::Http(reply) => write_http(stream, &reply).await,
        Response::Upgrade(payload) => write_upgrade(stream, &payload).await,
    }
}

fn find_headers_end(buffer: &[u8]) -> Option<usize> {
    buffer
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .map(|position| position + 4)
}

fn parse_content_length(line: &str) -> Option<usize> {
    let (name, value) = line.split_once(':')?;
    if !name.eq_ignore_ascii_case("content-length") {
        return None;
    }
    value.trim().parse::<usize>().ok()
}

async fn write_http(stream: &mut UnixStream, reply: &HttpReply) -> io::Result<()> {
    let mut head = format!("HTTP/1.1 {}\r\nConnection: close\r\n", reply.status);
    if let Some(content_type) = reply.content_type {
        write!(head, "Content-Type: {content_type}\r\n").expect("writing to a String cannot fail");
    }
    write!(head, "Content-Length: {}\r\n\r\n", reply.body.len())
        .expect("writing to a String cannot fail");
    stream.write_all(head.as_bytes()).await?;
    if !reply.body.is_empty() {
        stream.write_all(&reply.body).await?;
    }
    stream.flush().await?;
    stream.shutdown().await
}

async fn write_upgrade(stream: &mut UnixStream, payload: &[u8]) -> io::Result<()> {
    stream
        .write_all(
            b"HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: tcp\r\n\r\n",
        )
        .await?;
    if !payload.is_empty() {
        stream.write_all(payload).await?;
    }
    stream.flush().await?;
    stream.shutdown().await
}
