// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Browser build: Gmail API and Microsoft Graph accounts over `fetch`.
//! OAuth runs in the page's `rustbirdOAuth` script (`www/gui/oauth.js`);
//! tokens stay in page memory only.

use crate::demo_store::Store;
use js_sys::wasm_bindgen::{JsCast, JsValue};
use rustbird_app::remote::{push_ops, sync_remote, RemoteSync};
use rustbird_core::*;
use rustbird_proto::rest::{gmail::Gmail, graph::Graph, HttpClient, HttpRequest, HttpResponse, RemoteMailbox, RestError, SyncWindow};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use wasm_bindgen_futures::JsFuture;

/// First sync of a folder: this many days back, at most this many messages (Gmail).
const WINDOW_DAYS: i64 = 30;
const WINDOW_MAX: usize = 100;

thread_local! {
    static SYNC: RefCell<HashMap<String, RemoteSync>> = RefCell::default();
    static ACCOUNTS: RefCell<Vec<Account>> = RefCell::default();
    static PUSHING: Cell<bool> = const { Cell::new(false) };
    static PUSH_AGAIN: Cell<bool> = const { Cell::new(false) };
}

struct FetchHttp;

impl HttpClient for FetchHttp {
    async fn send(&self, req: HttpRequest) -> Result<HttpResponse, String> {
        let err = |e: JsValue| e.as_string().unwrap_or_else(|| format!("{e:?}"));
        let init = web_sys::RequestInit::new();
        init.set_method(req.method);
        let headers = web_sys::Headers::new().map_err(err)?;
        for (k, v) in &req.headers {
            headers.set(k, v).map_err(err)?;
        }
        init.set_headers(&headers);
        // Covers the request and reading the body.
        init.set_signal(Some(&web_sys::AbortSignal::timeout_with_u32(60_000)));
        if !req.body.is_empty() {
            init.set_body(&js_sys::Uint8Array::from(req.body.as_slice()));
        }
        let request = web_sys::Request::new_with_str_and_init(&req.url, &init).map_err(err)?;
        let window = web_sys::window().ok_or("no window")?;
        let resp: web_sys::Response = JsFuture::from(window.fetch_with_request(&request)).await.map_err(err)?.unchecked_into();
        let buf = JsFuture::from(resp.array_buffer().map_err(err)?).await.map_err(err)?;
        Ok(HttpResponse { status: resp.status(), body: js_sys::Uint8Array::new(&buf).to_vec() })
    }
}

/// `window.rustbirdOAuth[name](...args)`, awaited when it returns a promise.
async fn oauth_call(name: &str, args: &[&str]) -> Result<JsValue, String> {
    let glue = js_sys::Reflect::get(&js_sys::global(), &"rustbirdOAuth".into()).map_err(|_| "no OAuth glue")?;
    let f: js_sys::Function = js_sys::Reflect::get(&glue, &name.into())
        .ok()
        .and_then(|f| f.dyn_into().ok())
        .ok_or("the page has no rustbirdOAuth script")?;
    let arr: js_sys::Array = args.iter().map(|a| JsValue::from_str(a)).collect();
    let out = f.apply(&glue, &arr).map_err(|e| e.as_string().unwrap_or_else(|| format!("{e:?}")))?;
    match out.dyn_into::<js_sys::Promise>() {
        Ok(p) => JsFuture::from(p).await.map_err(|e| {
            js_sys::Reflect::get(&e, &"message".into()).ok().and_then(|m| m.as_string()).or_else(|| e.as_string()).unwrap_or_else(|| format!("{e:?}"))
        }),
        Err(v) => Ok(v),
    }
}

fn kind(p: &MailProvider) -> Option<(&'static str, &str)> {
    match p {
        MailProvider::Gmail { client_id } => Some(("gmail", client_id)),
        MailProvider::Graph { client_id } => Some(("graph", client_id)),
        MailProvider::Imap => None,
    }
}

/// API base: the production endpoint, or the page's debug override (`?rest_base=`).
async fn base(kind: &str) -> String {
    match oauth_call("base", &[kind]).await.ok().and_then(|v| v.as_string()) {
        Some(b) if kind == "gmail" => b,
        Some(b) => format!("{b}/v1.0"),
        None if kind == "gmail" => rustbird_proto::rest::gmail::DEFAULT_BASE.into(),
        None => rustbird_proto::rest::graph::DEFAULT_BASE.into(),
    }
}

/// Run `f` with the account's adapter (either provider; both share the trait).
macro_rules! with_mailbox {
    ($kind:expr, $token:expr, |$mb:ident| $body:expr) => {{
        let b = base($kind).await;
        if $kind == "gmail" {
            let $mb = Gmail::new(FetchHttp, &b, $token);
            $body
        } else {
            let $mb = Graph::new(FetchHttp, &b, $token);
            $body
        }
    }};
}

/// Interactive sign-in (opens the provider's consent popup); returns the account email.
pub async fn sign_in(provider: &MailProvider, login_hint: &str) -> Result<String, String> {
    let (k, client_id) = kind(provider).ok_or("not a REST account")?;
    if client_id.trim().is_empty() {
        return Err("Enter your OAuth client ID first.".into());
    }
    let token = oauth_call("signIn", &[k, client_id, login_hint]).await?.as_string().ok_or("no access token")?;
    let email = with_mailbox!(k, &token, |mb| mb.account_email().await).map_err(|e| e.to_string())?;
    oauth_call("adopt", &[k, client_id, &email]).await?;
    Ok(email)
}

async fn token(acc: &Account) -> Result<(&'static str, String), RestError> {
    let (k, client_id) = kind(&acc.provider).ok_or(RestError::ReauthNeeded("not a REST account".into()))?;
    let t = oauth_call("token", &[k, client_id, &acc.email]).await.map_err(RestError::ReauthNeeded)?;
    Ok((k, t.as_string().unwrap_or_default()))
}

fn window() -> SyncWindow {
    let now = (js_sys::Date::now() / 1000.0) as i64;
    SyncWindow { since_unix: now - WINDOW_DAYS * 86400, max_per_folder: WINDOW_MAX }
}

async fn sync_one(store: &Store, acc: &Account) -> Result<usize, RestError> {
    let (k, t) = token(acc).await?;
    let mut st = SYNC.with(|s| s.borrow_mut().remove(&acc.id)).unwrap_or_default();
    let mirror = store.mirror(&acc.id);
    let r = with_mailbox!(k, &t, |mb| sync_remote(&mb, &mirror, &mut st, &window()).await);
    SYNC.with(|s| s.borrow_mut().insert(acc.id.clone(), st));
    r
}

/// Get Messages for every REST account; returns the status line (`OK:` / `ERR:`) and new-mail counts.
pub async fn sync_all(store: Store, accounts: Vec<Account>) -> (String, Vec<(String, usize)>) {
    let rest: Vec<Account> = accounts.into_iter().filter(|a| !a.provider.is_imap()).collect();
    ACCOUNTS.with(|a| *a.borrow_mut() = rest.clone());
    if rest.is_empty() {
        return ("ERR: the browser build syncs Gmail API and Microsoft Graph accounts only; add one in Account Settings".into(), Vec::new());
    }
    let (mut parts, mut new_mail, mut failed) = (Vec::new(), Vec::new(), false);
    for acc in &rest {
        let label = acc.provider.label();
        match sync_one(&store, acc).await {
            Ok(n) => {
                store.drop_demo();
                parts.push(format!("{label} sync {}: {n} new messages", acc.email));
                if n > 0 {
                    new_mail.push((acc.email.clone(), n));
                }
            }
            Err(RestError::ReauthNeeded(_)) => {
                failed = true;
                parts.push(format!("{}: sign-in needed (Account Settings, Sign in)", acc.email));
            }
            Err(e) => {
                failed = true;
                parts.push(format!("{label} sync {} failed: {e}", acc.email));
            }
        }
    }
    let prefix = if failed { "ERR:" } else { "OK:" };
    (format!("{prefix} {}", parts.join(" · ")), new_mail)
}

/// Send through the account's provider.
pub async fn send(acc: Account, raw: Vec<u8>, bcc: Vec<String>) -> Result<(), String> {
    let (k, t) = token(&acc).await.map_err(|e| e.to_string())?;
    with_mailbox!(k, &t, |mb| mb.send(&raw, &bcc).await).map_err(|e| e.to_string())
}

/// Push queued local changes (read, star, move, delete) shortly after they happen.
pub fn push_soon(store: Store) {
    if PUSHING.with(|p| p.replace(true)) {
        PUSH_AGAIN.with(|a| a.set(true));
        return;
    }
    wasm_bindgen_futures::spawn_local(async move {
        loop {
            for id in store.accounts_with_ops() {
                let Some(acc) = ACCOUNTS.with(|a| a.borrow().iter().find(|a| a.id == id).cloned()) else { continue };
                let Some(st) = SYNC.with(|s| s.borrow().get(&id).cloned()) else { continue };
                let Ok((k, t)) = token(&acc).await else { continue };
                let mirror = store.mirror(&id);
                // Failures stay queued for the next Get Messages.
                let _ = with_mailbox!(k, &t, |mb| push_ops(&mb, &mirror, &st).await);
            }
            // Ops queued during this pass get one more pass.
            if !PUSH_AGAIN.with(|a| a.replace(false)) {
                break;
            }
        }
        PUSHING.with(|p| p.set(false));
    });
}
