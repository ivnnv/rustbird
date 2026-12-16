// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! rustbird-web: the IMAP client in a browser, over a Chrome Direct Socket.

use std::io::{self, Read, Write};
use std::sync::Arc;

use rustbird_proto::{ImapClient, Io};
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
extern "C" {
    /// Blocks the worker until socket bytes arrive; empty means closed.
    fn rb_sock_read(max: u32) -> js_sys::Uint8Array;
    fn rb_sock_write(bytes: &[u8]);
}

/// The raw socket, owned by the page; the worker reads and writes it through the page.
struct PageSocket;

impl Read for PageSocket {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let chunk = rb_sock_read(buf.len() as u32);
        let n = chunk.length() as usize;
        chunk.copy_to(&mut buf[..n]);
        Ok(n)
    }
}

impl Write for PageSocket {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        rb_sock_write(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct TlsSocket(rustls::StreamOwned<rustls::ClientConnection, PageSocket>);

impl Read for TlsSocket {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }
}

impl Write for TlsSocket {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

impl Io for TlsSocket {}

fn tls_socket(host: &str) -> Result<TlsSocket, String> {
    let roots = rustls::RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let config = rustls::ClientConfig::builder_with_provider(Arc::new(rustls_rustcrypto::provider()))
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .with_root_certificates(roots)
        .with_no_client_auth();
    let name = rustls::pki_types::ServerName::try_from(host.to_string()).map_err(|e| e.to_string())?;
    let conn = rustls::ClientConnection::new(Arc::new(config), name).map_err(|e| e.to_string())?;
    Ok(TlsSocket(rustls::StreamOwned::new(conn, PageSocket)))
}

fn header(raw: &[u8], name: &str) -> String {
    let text = String::from_utf8_lossy(raw);
    let prefix = format!("{}:", name.to_ascii_lowercase());
    let mut value = String::new();
    let mut inside = false;
    for line in text.lines() {
        if inside && (line.starts_with(' ') || line.starts_with('\t')) {
            value.push_str(line.trim_start());
            continue;
        }
        if inside {
            break;
        }
        if line.to_ascii_lowercase().starts_with(&prefix) {
            value = line[prefix.len()..].trim().to_string();
            inside = true;
        }
    }
    value
}

/// Signs in with a password over implicit TLS and returns the newest `count` Inbox headers as JSON.
#[wasm_bindgen]
pub fn inbox_headers(host: &str, user: &str, pass: &str, count: u32) -> Result<String, JsValue> {
    let fail = |stage: &str, e: String| JsValue::from_str(&format!("{stage}: {e}"));
    let socket = tls_socket(host).map_err(|e| fail("tls", e))?;
    let mut imap = ImapClient::new(Box::new(socket)).map_err(|e| fail("greeting", e.to_string()))?;
    imap.login(user, pass).map_err(|e| fail("login", e.to_string()))?;
    let inbox = imap.select("INBOX").map_err(|e| fail("select", e.to_string()))?;
    let uids = imap.search_uids("ALL").map_err(|e| fail("search", e.to_string()))?;
    let newest: Vec<u32> = uids.iter().rev().take(count as usize).copied().collect();
    let fetched = imap
        .fetch_uids(&newest, "(UID BODY.PEEK[HEADER.FIELDS (FROM SUBJECT DATE)])")
        .map_err(|e| fail("fetch", e.to_string()))?;
    let _ = imap.logout();
    let rows: Vec<serde_json::Value> = fetched
        .iter()
        .map(|m| {
            let raw = m.raw.as_deref().unwrap_or_default();
            serde_json::json!({
                "uid": m.uid,
                "from": header(raw, "From"),
                "subject": header(raw, "Subject"),
                "date": header(raw, "Date"),
            })
        })
        .collect();
    Ok(serde_json::json!({
        "greeting": imap.greeting,
        "exists": inbox.exists,
        "messages": rows,
    })
    .to_string())
}
