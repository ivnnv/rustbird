// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
//
// Graph sync behaviour modelled on Mozilla Thunderbird's comm-central
// rust/graph_xpcom and rust/ms_graph_tb (MPL-2.0); see NOTICE.

//! REST mail providers (Gmail API, Microsoft Graph) behind one set of
//! mailbox operations, so the rest of Rustbird keeps its own MIME
//! parser: messages come in as raw RFC 5322 bytes and go out as
//! Rustbird-built MIME. Transport is supplied by the caller through
//! [`HttpClient`] (browser `fetch`, or any native client).

pub mod gmail;
pub mod graph;

use rustbird_core::Flags;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// One HTTP request, built by an adapter and executed by an [`HttpClient`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HttpRequest {
    pub method: &'static str,
    pub url: String,
    pub headers: Vec<(&'static str, String)>,
    pub body: Vec<u8>,
}

impl HttpRequest {
    pub fn new(method: &'static str, url: impl Into<String>) -> Self {
        HttpRequest { method, url: url.into(), headers: Vec::new(), body: Vec::new() }
    }

    pub fn header(mut self, name: &'static str, value: impl Into<String>) -> Self {
        self.headers.push((name, value.into()));
        self
    }

    pub fn json(self, body: &impl Serialize) -> Self {
        let mut r = self.header("Content-Type", "application/json");
        r.body = serde_json::to_vec(body).unwrap_or_default();
        r
    }

    pub fn text(self, body: String) -> Self {
        let mut r = self.header("Content-Type", "text/plain");
        r.body = body.into_bytes();
        r
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HttpResponse {
    pub status: u16,
    pub body: Vec<u8>,
}

/// Executes requests; the error is a transport failure (no HTTP status).
#[allow(async_fn_in_trait)]
pub trait HttpClient {
    async fn send(&self, req: HttpRequest) -> Result<HttpResponse, String>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RestError {
    /// HTTP 401: the access token expired or was revoked; sign in again.
    ReauthNeeded(String),
    /// The saved sync cursor is no longer valid; a full resync is needed.
    CursorExpired,
    Http { status: u16, message: String },
    Transport(String),
    Decode(String),
}

impl std::fmt::Display for RestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RestError::ReauthNeeded(m) => write!(f, "sign-in needed: {m}"),
            RestError::CursorExpired => f.write_str("sync state expired"),
            RestError::Http { status, message } => write!(f, "HTTP {status}: {message}"),
            RestError::Transport(m) => write!(f, "network error: {m}"),
            RestError::Decode(m) => write!(f, "bad response: {m}"),
        }
    }
}

impl std::error::Error for RestError {}

pub type RestResult<T> = Result<T, RestError>;

/// A remote folder (Gmail label or Graph mailFolder) and the local folder it maps to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteFolder {
    pub id: String,
    pub name: String,
}

/// Where a message lives (remote folder ids) and its flags.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MessageState {
    pub folders: Vec<String>,
    pub flags: Flags,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    /// New or changed message. `state: None` means it arrives with [`RemoteMailbox::fetch`].
    Upsert { id: String, state: Option<MessageState> },
    /// Gone from `folder`, or from the whole mailbox when `folder` is `None`.
    Removed { id: String, folder: Option<String> },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fetched {
    pub raw: Vec<u8>,
    pub state: Option<MessageState>,
}

/// Opaque per-account sync cursors (Gmail: one history id; Graph: one delta link per folder).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncState {
    pub cursors: BTreeMap<String, String>,
}

/// How much history the first sync of a folder downloads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SyncWindow {
    /// Only messages received at or after this Unix time.
    pub since_unix: i64,
    /// Gmail only: at most this many newest messages per folder.
    pub max_per_folder: usize,
}

/// Mailbox operations a REST provider offers; ids are the provider's own.
#[allow(async_fn_in_trait)]
pub trait RemoteMailbox {
    async fn account_email(&self) -> RestResult<String>;
    async fn list_folders(&self) -> RestResult<Vec<RemoteFolder>>;
    /// Changes since `state` (everything in `window` when `state` is empty); advances `state`.
    async fn changes(
        &self,
        folders: &[RemoteFolder],
        state: &mut SyncState,
        window: &SyncWindow,
    ) -> RestResult<Vec<Change>>;
    async fn fetch(&self, id: &str) -> RestResult<Fetched>;
    async fn set_flags(&self, id: &str, add: Flags, remove: Flags) -> RestResult<()>;
    async fn move_message(&self, id: &str, from: &str, to: &str) -> RestResult<()>;
    /// Move to the provider's trash.
    async fn trash(&self, id: &str, from: &str) -> RestResult<()>;
    /// Permanently delete (a message already in the trash).
    async fn delete(&self, id: &str) -> RestResult<()>;
    /// Send Rustbird-built MIME; `bcc` lists the envelope-only recipients.
    async fn send(&self, raw: &[u8], bcc: &[String]) -> RestResult<()>;
}

/// Send `req` and map non-2xx statuses: 401 to [`RestError::ReauthNeeded`].
pub(crate) async fn execute(http: &impl HttpClient, req: HttpRequest) -> RestResult<HttpResponse> {
    let resp = http.send(req).await.map_err(RestError::Transport)?;
    match resp.status {
        200..=299 => Ok(resp),
        401 => Err(RestError::ReauthNeeded(error_message(&resp.body).1)),
        status => {
            let (codes, message) = error_message(&resp.body);
            let message = if codes.is_empty() { message } else { format!("{codes}: {message}") };
            Err(RestError::Http { status, message })
        }
    }
}

pub(crate) async fn execute_json<T: for<'de> Deserialize<'de>>(
    http: &impl HttpClient,
    req: HttpRequest,
) -> RestResult<T> {
    let resp = execute(http, req).await?;
    serde_json::from_slice(&resp.body).map_err(|e| RestError::Decode(e.to_string()))
}

/// Error codes (Graph's string `code` and `innerError.code`) and `error.message`
/// from either API's error body, else the start of the body.
pub(crate) fn error_message(body: &[u8]) -> (String, String) {
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(body) else {
        return (String::new(), String::from_utf8_lossy(&body[..body.len().min(200)]).into_owned());
    };
    let e = &v["error"];
    let codes: Vec<&str> = [&e["code"], &e["innerError"]["code"]].iter().filter_map(|c| c.as_str()).collect();
    let message = e["message"].as_str().filter(|m| !m.is_empty()).map(str::to_string);
    (codes.join("/"), message.unwrap_or_else(|| codes.join("/")))
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Base64 (`url`: base64url alphabet without padding, else standard with padding).
pub fn b64_encode(data: &[u8], url: bool) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for ch in data.chunks(3) {
        let n = (ch[0] as u32) << 16 | (*ch.get(1).unwrap_or(&0) as u32) << 8 | *ch.get(2).unwrap_or(&0) as u32;
        for i in 0..=ch.len() {
            let mut c = B64[(n >> (18 - 6 * i)) as usize & 63];
            if url {
                c = match c {
                    b'+' => b'-',
                    b'/' => b'_',
                    c => c,
                };
            }
            out.push(c as char);
        }
        if !url {
            for _ in ch.len()..3 {
                out.push('=');
            }
        }
    }
    out
}

/// Decode base64 or base64url, padded or not; whitespace is skipped.
pub fn b64_decode(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() / 4 * 3);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' | b'\r' | b'\n' | b' ' | b'\t' => continue,
            _ => return None,
        };
        acc = acc << 6 | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}

/// Percent-encode a query value (RFC 3986 unreserved characters kept).
pub(crate) fn pct(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Insert a `Bcc:` header (REST send reads recipients from the MIME headers).
pub fn with_bcc_header(raw: &[u8], bcc: &[String]) -> Vec<u8> {
    if bcc.is_empty() {
        return raw.to_vec();
    }
    let mut out = format!("Bcc: {}\r\n", bcc.join(", ")).into_bytes();
    out.extend_from_slice(raw);
    out
}

#[cfg(test)]
pub(crate) mod test_util {
    use super::*;
    use std::cell::RefCell;
    use std::collections::VecDeque;

    /// Replays canned responses in order and records every request.
    #[derive(Default)]
    pub struct FakeHttp {
        pub responses: RefCell<VecDeque<HttpResponse>>,
        pub requests: RefCell<Vec<HttpRequest>>,
    }

    impl FakeHttp {
        pub fn new(responses: &[(u16, &str)]) -> Self {
            let fake = FakeHttp::default();
            for (status, body) in responses {
                fake.responses.borrow_mut().push_back(HttpResponse { status: *status, body: body.as_bytes().to_vec() });
            }
            fake
        }

        pub fn urls(&self) -> Vec<String> {
            self.requests.borrow().iter().map(|r| format!("{} {}", r.method, r.url)).collect()
        }
    }

    impl HttpClient for FakeHttp {
        async fn send(&self, req: HttpRequest) -> Result<HttpResponse, String> {
            self.requests.borrow_mut().push(req);
            self.responses.borrow_mut().pop_front().ok_or_else(|| "no canned response left".to_string())
        }
    }

    /// Drive a future whose I/O completes immediately (the fake above).
    pub fn block_on<F: std::future::Future>(fut: F) -> F::Output {
        let mut fut = std::pin::pin!(fut);
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        match fut.as_mut().poll(&mut cx) {
            std::task::Poll::Ready(v) => v,
            std::task::Poll::Pending => panic!("fake I/O never pends"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_round_trips_both_alphabets() {
        let data = b"Subject: \xff\xfe?>\r\n\r\nhi";
        let url = b64_encode(data, true);
        assert!(!url.contains('+') && !url.contains('/') && !url.contains('='));
        assert_eq!(b64_decode(&url).unwrap(), data);
        let std = b64_encode(data, false);
        assert!(std.ends_with('='));
        assert_eq!(b64_decode(&std).unwrap(), data);
        assert_eq!(b64_encode(b"Man", false), "TWFu");
        assert_eq!(b64_encode(b"Ma", false), "TWE=");
        assert!(b64_decode("bad*").is_none());
    }

    #[test]
    fn error_message_reads_both_shapes() {
        let gmail = br#"{"error":{"code":401,"message":"Request had invalid authentication credentials.","status":"UNAUTHENTICATED"}}"#;
        assert_eq!(error_message(gmail), (String::new(), "Request had invalid authentication credentials.".into()));
        let graph = br#"{"error":{"code":"SyncStateNotFound","message":"","innerError":{"code":"syncStateNotFound"}}}"#;
        assert_eq!(error_message(graph).1, "SyncStateNotFound/syncStateNotFound");
        assert_eq!(error_message(b"plain").1, "plain");
    }

    #[test]
    fn bcc_header_is_prepended() {
        assert_eq!(with_bcc_header(b"To: a\r\n\r\nx", &[]), b"To: a\r\n\r\nx");
        let out = with_bcc_header(b"To: a\r\n\r\nx", &["b@x".into(), "c@y".into()]);
        assert!(out.starts_with(b"Bcc: b@x, c@y\r\nTo: a"));
    }
}
