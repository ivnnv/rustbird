// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
//
// Behaviour modelled on Mozilla Thunderbird's comm-central
// rust/graph_xpcom (sync_folder_hierarchy, sync_messages_for_folder,
// send_message) and the field names of rust/ms_graph_tb (MPL-2.0); see NOTICE.

//! Microsoft Graph mail adapter. Special folders are found by their
//! well-known names, as Thunderbird does (v1.0 has no `wellKnownName`);
//! sync keeps one message `delta` link per folder; an expired link
//! (HTTP 410, `syncStateNotFound`, `resyncRequired`) asks for a full
//! resync. Ids are requested as immutable so a move keeps the id.

use super::*;
use rustbird_core::{local_folder_for_remote, FOLDER_ARCHIVE, FOLDER_DRAFTS, FOLDER_INBOX, FOLDER_JUNK, FOLDER_SENT, FOLDER_TRASH};
use std::collections::HashMap;

pub const DEFAULT_BASE: &str = "https://graph.microsoft.com/v1.0";
pub const SCOPE: &str = "offline_access User.Read Mail.ReadWrite Mail.Send";
const PREFER: &str = "odata.maxpagesize=50, IdType=\"ImmutableId\"";
const DELTA_SELECT: &str = "isRead,flag,parentFolderId,isDraft";

/// Well-known folder names synced as Rustbird's special folders, in display order.
const WELL_KNOWN: [(&str, &str); 6] = [
    ("inbox", FOLDER_INBOX),
    ("sentitems", FOLDER_SENT),
    ("drafts", FOLDER_DRAFTS),
    ("archive", FOLDER_ARCHIVE),
    ("junkemail", FOLDER_JUNK),
    ("deleteditems", FOLDER_TRASH),
];
/// Well-known folders that are never synced (and roots of the folder tree).
const SKIPPED: [&str; 2] = ["msgfolderroot", "outbox"];

pub struct Graph<H> {
    http: H,
    base: String,
    token: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MailFolder {
    id: String,
    #[serde(default)]
    display_name: String,
    #[serde(default)]
    parent_folder_id: String,
}

#[derive(Deserialize)]
struct Page<T> {
    #[serde(default = "Vec::new")]
    value: Vec<T>,
    #[serde(rename = "@odata.nextLink")]
    next_link: Option<String>,
    #[serde(rename = "@odata.deltaLink")]
    delta_link: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct FollowupFlag {
    flag_status: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeltaMessage {
    id: String,
    is_read: Option<bool>,
    is_draft: Option<bool>,
    parent_folder_id: Option<String>,
    flag: Option<FollowupFlag>,
    #[serde(rename = "@removed")]
    removed: Option<serde_json::Value>,
}

impl DeltaMessage {
    fn flags(&self) -> Flags {
        let mut f = Flags::default();
        // As in Thunderbird: a message without `isRead` counts as read.
        if self.is_read.unwrap_or(true) {
            f.insert(Flags::SEEN);
        }
        if self.flag.as_ref().and_then(|x| x.flag_status.as_deref()) == Some("flagged") {
            f.insert(Flags::FLAGGED);
        }
        if self.is_draft == Some(true) {
            f.insert(Flags::DRAFT);
        }
        f
    }
}

/// Graph's `YYYY-MM-DDTHH:MM:SSZ` for a Unix time.
fn iso8601(unix: i64) -> String {
    let (y, m, d) = rustbird_core::civil_from_days(unix.div_euclid(86400));
    let s = unix.rem_euclid(86400);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", s / 3600, s / 60 % 60, s % 60)
}

/// Delta links that invalidate the cursor: 410, or the codes Thunderbird checks.
fn cursor_expired(e: &RestError) -> bool {
    match e {
        RestError::Http { status: 410, .. } => true,
        RestError::Http { message, .. } => message.contains("syncStateNotFound") || message.contains("resyncRequired"),
        _ => false,
    }
}

impl<H: HttpClient> Graph<H> {
    /// `base`: API root, [`DEFAULT_BASE`] in production (a mock server in tests).
    pub fn new(http: H, base: &str, token: &str) -> Self {
        Graph { http, base: base.trim_end_matches('/').to_string(), token: token.to_string() }
    }

    fn url(&self, path: &str) -> String {
        format!("{}/me/{path}", self.base)
    }

    fn req(&self, method: &'static str, url: String) -> HttpRequest {
        HttpRequest::new(method, url)
            .header("Authorization", format!("Bearer {}", self.token))
            .header("Prefer", PREFER)
    }

    async fn get<T: for<'de> Deserialize<'de>>(&self, url: String) -> RestResult<T> {
        execute_json(&self.http, self.req("GET", url)).await
    }

    /// Follow `@odata.nextLink` to the end; returns the items and the final delta link.
    async fn all_pages<T: for<'de> Deserialize<'de>>(&self, mut url: String) -> RestResult<(Vec<T>, Option<String>)> {
        let mut items = Vec::new();
        loop {
            let page: Page<T> = self.get(url).await?;
            items.extend(page.value);
            match page.next_link {
                Some(next) => url = next,
                None => return Ok((items, page.delta_link)),
            }
        }
    }

    async fn folder_delta(&self, folder: &RemoteFolder, cursor: Option<&String>, window: &SyncWindow) -> RestResult<(Vec<Change>, Option<String>)> {
        let url = match cursor {
            Some(link) => link.clone(),
            None => self.url(&format!(
                "mailFolders/{}/messages/delta?$select={DELTA_SELECT}&$filter={}",
                pct(&folder.id),
                pct(&format!("receivedDateTime ge {}", iso8601(window.since_unix)))
            )),
        };
        let (items, delta) = self.all_pages::<DeltaMessage>(url).await?;
        let changes = items
            .into_iter()
            .map(|m| match m.removed {
                Some(_) => Change::Removed { id: m.id, folder: Some(folder.id.clone()) },
                None => {
                    let flags = m.flags();
                    let parent = m.parent_folder_id.unwrap_or_else(|| folder.id.clone());
                    Change::Upsert { id: m.id, state: Some(MessageState { folders: vec![parent], flags }) }
                }
            })
            .collect();
        Ok((changes, delta))
    }
}

impl<H: HttpClient> RemoteMailbox for Graph<H> {
    async fn account_email(&self) -> RestResult<String> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Me {
            mail: Option<String>,
            user_principal_name: Option<String>,
        }
        let me: Me = self.get(format!("{}/me?$select=mail,userPrincipalName", self.base)).await?;
        me.mail.or(me.user_principal_name).ok_or_else(|| RestError::Decode("no mail address on /me".into()))
    }

    async fn list_folders(&self) -> RestResult<Vec<RemoteFolder>> {
        let mut special: HashMap<String, &'static str> = HashMap::new();
        let mut skipped: Vec<String> = Vec::new();
        for (wk, local) in WELL_KNOWN.iter().map(|(w, l)| (*w, Some(*l))).chain(SKIPPED.iter().map(|w| (*w, None))) {
            match self.get::<MailFolder>(self.url(&format!("mailFolders/{wk}"))).await {
                Ok(f) => match local {
                    Some(l) => {
                        special.insert(f.id, l);
                    }
                    None => skipped.push(f.id),
                },
                // Not every mailbox has every well-known folder (e.g. Archive).
                Err(RestError::Http { status: 404, .. }) => {}
                Err(e) => return Err(e),
            }
        }
        let (all, _) = self.all_pages::<MailFolder>(self.url("mailFolders/delta?$select=displayName,parentFolderId")).await?;
        let by_id: HashMap<&str, &MailFolder> = all.iter().map(|f| (f.id.as_str(), f)).collect();
        let path = |f: &MailFolder| -> String {
            let mut segs = vec![f.display_name.replace('/', "_")];
            let mut parent = f.parent_folder_id.as_str();
            for _ in 0..32 {
                if let Some(l) = special.get(parent) {
                    segs.push(l.to_string());
                    break;
                }
                match by_id.get(parent) {
                    Some(p) if !skipped.contains(&p.id) => {
                        segs.push(p.display_name.replace('/', "_"));
                        parent = p.parent_folder_id.as_str();
                    }
                    _ => break,
                }
            }
            segs.reverse();
            local_folder_for_remote(&segs.join("/"))
        };
        let mut out: Vec<RemoteFolder> = WELL_KNOWN
            .iter()
            .filter_map(|(_, l)| special.iter().find(|(_, v)| *v == l).map(|(id, l)| RemoteFolder { id: id.clone(), name: l.to_string() }))
            .collect();
        let mut rest: Vec<RemoteFolder> = all
            .iter()
            .filter(|f| !special.contains_key(&f.id) && !skipped.contains(&f.id))
            .map(|f| RemoteFolder { id: f.id.clone(), name: path(f) })
            .collect();
        rest.sort_by(|a, b| a.name.cmp(&b.name));
        out.extend(rest);
        Ok(out)
    }

    async fn changes(&self, folders: &[RemoteFolder], state: &mut SyncState, window: &SyncWindow) -> RestResult<Vec<Change>> {
        let mut out = Vec::new();
        for f in folders {
            let (changes, delta) = match self.folder_delta(f, state.cursors.get(&f.id), window).await {
                Err(e) if cursor_expired(&e) => return Err(RestError::CursorExpired),
                r => r?,
            };
            out.extend(changes);
            if let Some(d) = delta {
                state.cursors.insert(f.id.clone(), d);
            }
        }
        Ok(out)
    }

    async fn fetch(&self, id: &str) -> RestResult<Fetched> {
        let resp = execute(&self.http, self.req("GET", self.url(&format!("messages/{}/$value", pct(id))))).await?;
        Ok(Fetched { raw: resp.body, state: None })
    }

    async fn set_flags(&self, id: &str, add: Flags, remove: Flags) -> RestResult<()> {
        let mut body = serde_json::Map::new();
        for (on, value) in [(true, add), (false, remove)] {
            if value.contains(Flags::SEEN) {
                body.insert("isRead".into(), on.into());
            }
            if value.contains(Flags::FLAGGED) {
                body.insert("flag".into(), serde_json::json!({ "flagStatus": if on { "flagged" } else { "notFlagged" } }));
            }
        }
        if body.is_empty() {
            return Ok(());
        }
        execute(&self.http, self.req("PATCH", self.url(&format!("messages/{}", pct(id)))).json(&body)).await?;
        Ok(())
    }

    async fn move_message(&self, id: &str, _from: &str, to: &str) -> RestResult<()> {
        let body = serde_json::json!({ "destinationId": to });
        execute(&self.http, self.req("POST", self.url(&format!("messages/{}/move", pct(id)))).json(&body)).await?;
        Ok(())
    }

    async fn trash(&self, id: &str, from: &str) -> RestResult<()> {
        self.move_message(id, from, "deleteditems").await
    }

    async fn delete(&self, id: &str) -> RestResult<()> {
        execute(&self.http, self.req("DELETE", self.url(&format!("messages/{}", pct(id))))).await?;
        Ok(())
    }

    /// MIME `sendMail` cannot carry Bcc; with Bcc, follow Thunderbird:
    /// create a draft from the MIME, PATCH the Bcc list in, then send it.
    async fn send(&self, raw: &[u8], bcc: &[String]) -> RestResult<()> {
        let mime = b64_encode(raw, false);
        if bcc.is_empty() {
            execute(&self.http, self.req("POST", self.url("sendMail")).text(mime)).await?;
            return Ok(());
        }
        #[derive(Deserialize)]
        struct Created {
            id: String,
        }
        let draft: Created = execute_json(&self.http, self.req("POST", self.url("messages")).text(mime)).await?;
        let recipients: Vec<_> = bcc.iter().map(|a| serde_json::json!({ "emailAddress": { "address": a } })).collect();
        let patch = serde_json::json!({ "bccRecipients": recipients });
        let msg = self.url(&format!("messages/{}", pct(&draft.id)));
        let err = match execute(&self.http, self.req("PATCH", msg.clone()).json(&patch)).await {
            Err(e) => e,
            Ok(_) => match execute(&self.http, self.req("POST", format!("{msg}/send"))).await {
                Ok(_) => return Ok(()),
                // A network error may still have sent it: keep the draft.
                Err(e @ RestError::Transport(_)) => return Err(e),
                Err(e) => e,
            },
        };
        let _ = execute(&self.http, self.req("DELETE", msg)).await;
        Err(err)
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_util::{block_on, FakeHttp};
    use super::*;

    macro_rules! fx {
        ($name:literal) => {
            include_str!(concat!("../../tests/fixtures/rest/graph/", $name))
        };
    }

    const NOT_FOUND: &str = r#"{"error":{"code":"ErrorFolderNotFound","message":"The specified folder could not be found in the store."}}"#;

    fn graph(responses: &[(u16, &str)]) -> Graph<FakeHttp> {
        Graph::new(FakeHttp::new(responses), "https://mock.test/v1.0", "tok")
    }

    fn folder_responses() -> Vec<(u16, &'static str)> {
        vec![
            (200, fx!("wellknown_inbox.json")),
            (200, fx!("wellknown_sentitems.json")),
            (200, fx!("wellknown_drafts.json")),
            (404, NOT_FOUND),
            (200, fx!("wellknown_junkemail.json")),
            (200, fx!("wellknown_deleteditems.json")),
            (200, fx!("wellknown_msgfolderroot.json")),
            (200, fx!("wellknown_outbox.json")),
            (200, fx!("folders_delta_1.json")),
            (200, fx!("folders_delta_2.json")),
        ]
    }

    fn window() -> SyncWindow {
        SyncWindow { since_unix: 1_763_337_600, max_per_folder: 50 }
    }

    #[test]
    fn folders_resolve_well_known_names_and_nest() {
        let g = graph(&folder_responses());
        let f = block_on(g.list_folders()).unwrap();
        let names: Vec<(&str, &str)> = f.iter().map(|f| (f.id.as_str(), f.name.as_str())).collect();
        assert_eq!(
            names,
            [
                ("AQMkADAwATM0MDAAMS1inbox", "Inbox"),
                ("AQMkADAwATM0MDAAMS1sent", "Sent"),
                ("AQMkADAwATM0MDAAMS1drafts", "Drafts"),
                ("AQMkADAwATM0MDAAMS1junk", "Junk"),
                ("AQMkADAwATM0MDAAMS1deleted", "Trash"),
                ("AQMkADAwATM0MDAAMS1archive", "Archive"),
                ("AQMkADAwATM0MDAAMS1convhist", "Conversation History"),
                ("AQMkADAwATM0MDAAMS1projects", "Inbox/Projects"),
            ],
            "archive 404s by name, so it is listed as an ordinary folder"
        );
        let urls = g.http.urls();
        assert_eq!(urls[0], "GET https://mock.test/v1.0/me/mailFolders/inbox");
        assert_eq!(urls[8], "GET https://mock.test/v1.0/me/mailFolders/delta?$select=displayName,parentFolderId");
        assert_eq!(urls[9], "GET https://graph.microsoft.com/v1.0/me/mailFolders/delta?$skiptoken=FOLDERS2");
        let headers = &g.http.requests.borrow()[0].headers;
        assert!(headers.contains(&("Prefer", PREFER.into())));
    }

    fn inbox() -> RemoteFolder {
        RemoteFolder { id: "AQMkADAwATM0MDAAMS1inbox".into(), name: "Inbox".into() }
    }

    fn sent() -> RemoteFolder {
        RemoteFolder { id: "AQMkADAwATM0MDAAMS1sent".into(), name: "Sent".into() }
    }

    #[test]
    fn initial_delta_pages_to_a_delta_link_per_folder() {
        let g = graph(&[
            (200, fx!("messages_delta_inbox_1.json")),
            (200, fx!("messages_delta_inbox_2.json")),
            (200, fx!("messages_delta_sent.json")),
        ]);
        let mut st = SyncState::default();
        let changes = block_on(g.changes(&[inbox(), sent()], &mut st, &window())).unwrap();
        let urls = g.http.urls();
        assert_eq!(
            urls[0],
            "GET https://mock.test/v1.0/me/mailFolders/AQMkADAwATM0MDAAMS1inbox/messages/delta?$select=isRead,flag,parentFolderId,isDraft&$filter=receivedDateTime%20ge%202025-11-17T00%3A00%3A00Z"
        );
        assert!(urls[1].ends_with("$skiptoken=INBOX2"));
        assert_eq!(
            changes,
            [
                Change::Upsert {
                    id: "AAMkAGg1".into(),
                    state: Some(MessageState { folders: vec![inbox().id], flags: Flags::default() })
                },
                Change::Upsert {
                    id: "AAMkAGg2".into(),
                    state: Some(MessageState { folders: vec![inbox().id], flags: Flags(Flags::SEEN.0 | Flags::FLAGGED.0) })
                },
                Change::Upsert {
                    id: "AAMkAGg3".into(),
                    state: Some(MessageState { folders: vec![sent().id], flags: Flags::SEEN })
                },
            ]
        );
        assert!(st.cursors[&inbox().id].ends_with("$deltatoken=INBOXD1"));
        assert!(st.cursors[&sent().id].ends_with("$deltatoken=SENTD1"));
    }

    #[test]
    fn incremental_delta_reports_flag_changes_removals_and_new_mail() {
        let g = graph(&[(200, fx!("messages_delta_inbox_incr.json"))]);
        let mut st = SyncState::default();
        st.cursors.insert(inbox().id, "https://graph.microsoft.com/v1.0/me/mailFolders/AQMkADAwATM0MDAAMS1inbox/messages/delta?$deltatoken=INBOXD1".into());
        let changes = block_on(g.changes(&[inbox()], &mut st, &window())).unwrap();
        assert_eq!(g.http.urls(), ["GET https://graph.microsoft.com/v1.0/me/mailFolders/AQMkADAwATM0MDAAMS1inbox/messages/delta?$deltatoken=INBOXD1"]);
        assert_eq!(
            changes,
            [
                Change::Upsert {
                    id: "AAMkAGg1".into(),
                    state: Some(MessageState { folders: vec![inbox().id], flags: Flags(Flags::SEEN.0 | Flags::FLAGGED.0) })
                },
                Change::Removed { id: "AAMkAGg2".into(), folder: Some(inbox().id) },
                Change::Upsert {
                    id: "AAMkAGg4".into(),
                    state: Some(MessageState { folders: vec![inbox().id], flags: Flags::default() })
                },
            ]
        );
        assert!(st.cursors[&inbox().id].ends_with("$deltatoken=INBOXD2"));
    }

    #[test]
    fn expired_delta_link_asks_for_full_resync() {
        let g = graph(&[(410, fx!("error_410.json"))]);
        let mut st = SyncState::default();
        st.cursors.insert(inbox().id, "https://graph.microsoft.com/old".into());
        assert_eq!(block_on(g.changes(&[inbox()], &mut st, &window())), Err(RestError::CursorExpired));
        assert!(cursor_expired(&RestError::Http { status: 400, message: "resyncRequired".into() }));
    }

    #[test]
    fn fetch_returns_raw_mime_from_value() {
        let g = graph(&[(200, fx!("message_AAMkAGg1.eml"))]);
        let f = block_on(g.fetch("AAMkAGg1")).unwrap();
        assert_eq!(g.http.urls(), ["GET https://mock.test/v1.0/me/messages/AAMkAGg1/$value"]);
        assert!(f.raw.starts_with(b"From: Grace Hopper <grace@cobol.example>\r\n"));
        assert_eq!(f.state, None);
    }

    #[test]
    fn flag_move_and_delete_requests() {
        let g = graph(&[(200, "{}"), (201, "{}"), (201, "{}"), (204, "")]);
        block_on(g.set_flags("AAMkAGg1", Flags::SEEN, Flags::FLAGGED)).unwrap();
        block_on(g.move_message("AAMkAGg1", "inbox-id", "junk-id")).unwrap();
        block_on(g.trash("AAMkAGg1", "inbox-id")).unwrap();
        block_on(g.delete("AAMkAGg1")).unwrap();
        let reqs = g.http.requests.borrow();
        assert_eq!((reqs[0].method, reqs[0].url.as_str()), ("PATCH", "https://mock.test/v1.0/me/messages/AAMkAGg1"));
        let patch: serde_json::Value = serde_json::from_slice(&reqs[0].body).unwrap();
        assert_eq!(patch, serde_json::json!({ "isRead": true, "flag": { "flagStatus": "notFlagged" } }));
        assert_eq!(reqs[1].url, "https://mock.test/v1.0/me/messages/AAMkAGg1/move");
        assert_eq!(String::from_utf8_lossy(&reqs[1].body), r#"{"destinationId":"junk-id"}"#);
        assert_eq!(String::from_utf8_lossy(&reqs[2].body), r#"{"destinationId":"deleteditems"}"#);
        assert_eq!(reqs[3].method, "DELETE");
    }

    #[test]
    fn send_posts_base64_mime_as_text_plain() {
        let g = graph(&[(202, "")]);
        let raw = b"From: a@outlook.com\r\nTo: b@x.example\r\nSubject: hi\r\n\r\nbody\r\n";
        block_on(g.send(raw, &[])).unwrap();
        let req = &g.http.requests.borrow()[0];
        assert_eq!((req.method, req.url.as_str()), ("POST", "https://mock.test/v1.0/me/sendMail"));
        assert!(req.headers.contains(&("Content-Type", "text/plain".into())));
        assert_eq!(b64_decode(std::str::from_utf8(&req.body).unwrap()).unwrap(), raw);
    }

    #[test]
    fn send_with_bcc_creates_patches_then_sends_a_draft() {
        let g = graph(&[(201, fx!("create_message.json")), (200, "{}"), (202, "")]);
        block_on(g.send(b"To: b@x.example\r\n\r\nx", &["hidden@x.example".into()])).unwrap();
        assert_eq!(
            g.http.urls(),
            [
                "POST https://mock.test/v1.0/me/messages",
                "PATCH https://mock.test/v1.0/me/messages/AAMkAGg9",
                "POST https://mock.test/v1.0/me/messages/AAMkAGg9/send",
            ]
        );
        let patch = String::from_utf8(g.http.requests.borrow()[1].body.clone()).unwrap();
        assert_eq!(patch, r#"{"bccRecipients":[{"emailAddress":{"address":"hidden@x.example"}}]}"#);
    }

    #[test]
    fn send_with_bcc_deletes_the_draft_when_send_fails() {
        let g = graph(&[(201, fx!("create_message.json")), (200, "{}"), (500, "{}"), (204, "")]);
        assert!(matches!(block_on(g.send(b"x", &["h@x.example".into()])), Err(RestError::Http { status: 500, .. })));
        assert_eq!(g.http.urls()[3], "DELETE https://mock.test/v1.0/me/messages/AAMkAGg9");
        let g = graph(&[(201, fx!("create_message.json")), (200, "{}")]);
        assert!(matches!(block_on(g.send(b"x", &["h@x.example".into()])), Err(RestError::Transport(_))));
        assert_eq!(g.http.urls().len(), 3, "a network error on send keeps the draft");
    }

    #[test]
    fn expired_token_maps_to_reauth() {
        let g = graph(&[(401, fx!("error_401.json"))]);
        assert_eq!(
            block_on(g.fetch("x")),
            Err(RestError::ReauthNeeded("Lifetime validation failed, the token is expired.".into()))
        );
    }

    #[test]
    fn account_email_falls_back_to_user_principal_name() {
        let g = graph(&[(200, fx!("me.json"))]);
        assert_eq!(block_on(g.account_email()).unwrap(), "ada.rustbird@outlook.com");
        assert_eq!(g.http.urls(), ["GET https://mock.test/v1.0/me?$select=mail,userPrincipalName"]);
    }
}
