// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Gmail API adapter. Labels become folders the way Gmail's IMAP
//! presents them (one message shows in every folder whose label it
//! carries); `UNREAD` and `STARRED` become flags; sync is
//! `users.history.list` from a saved history id.

use super::*;
use rustbird_core::{local_folder_for_remote, FOLDER_DRAFTS, FOLDER_INBOX, FOLDER_JUNK, FOLDER_SENT, FOLDER_TRASH};

pub const DEFAULT_BASE: &str = "https://gmail.googleapis.com";
pub const SCOPE: &str = "https://www.googleapis.com/auth/gmail.modify";
const HISTORY: &str = "history";
const PAGE: usize = 500;

/// System labels shown as folders, with their local names.
const SYSTEM_FOLDERS: [(&str, &str); 5] = [
    ("INBOX", FOLDER_INBOX),
    ("SENT", FOLDER_SENT),
    ("DRAFT", FOLDER_DRAFTS),
    ("SPAM", FOLDER_JUNK),
    ("TRASH", FOLDER_TRASH),
];

pub struct Gmail<H> {
    http: H,
    base: String,
    token: String,
}

#[derive(Deserialize)]
struct Label {
    id: String,
    name: String,
    #[serde(rename = "type", default)]
    kind: String,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct MessageRef {
    id: String,
    label_ids: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawMessage {
    raw: String,
    #[serde(default)]
    label_ids: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListPage {
    #[serde(default)]
    messages: Vec<MessageRef>,
    next_page_token: Option<String>,
}

#[derive(Deserialize)]
struct Wrapped {
    message: MessageRef,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct HistoryRecord {
    messages_added: Vec<Wrapped>,
    messages_deleted: Vec<Wrapped>,
    labels_added: Vec<Wrapped>,
    labels_removed: Vec<Wrapped>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HistoryPage {
    #[serde(default)]
    history: Vec<HistoryRecord>,
    next_page_token: Option<String>,
    history_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Profile {
    email_address: String,
    history_id: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Modify<'a> {
    add_label_ids: Vec<&'a str>,
    remove_label_ids: Vec<&'a str>,
}

/// Flags carried by a label set.
pub fn flags_from_labels(labels: &[String]) -> Flags {
    let has = |l: &str| labels.iter().any(|x| x == l);
    let mut f = Flags::default();
    if !has("UNREAD") {
        f.insert(Flags::SEEN);
    }
    if has("STARRED") {
        f.insert(Flags::FLAGGED);
    }
    if has("DRAFT") {
        f.insert(Flags::DRAFT);
    }
    f
}

/// Labels to add and remove for a flag change.
fn flag_labels(add: Flags, remove: Flags) -> (Vec<&'static str>, Vec<&'static str>) {
    let (mut plus, mut minus) = (Vec::new(), Vec::new());
    if add.contains(Flags::SEEN) {
        minus.push("UNREAD");
    }
    if remove.contains(Flags::SEEN) {
        plus.push("UNREAD");
    }
    if add.contains(Flags::FLAGGED) {
        plus.push("STARRED");
    }
    if remove.contains(Flags::FLAGGED) {
        minus.push("STARRED");
    }
    (plus, minus)
}

fn state(labels: &[String], folders: &[RemoteFolder]) -> MessageState {
    MessageState {
        folders: labels.iter().filter(|l| folders.iter().any(|f| &f.id == *l)).cloned().collect(),
        flags: flags_from_labels(labels),
    }
}

impl<H: HttpClient> Gmail<H> {
    /// `base`: API origin, [`DEFAULT_BASE`] in production (a mock server in tests).
    pub fn new(http: H, base: &str, token: &str) -> Self {
        Gmail { http, base: base.trim_end_matches('/').to_string(), token: token.to_string() }
    }

    fn req(&self, method: &'static str, path: &str) -> HttpRequest {
        HttpRequest::new(method, format!("{}/gmail/v1/users/me/{path}", self.base))
            .header("Authorization", format!("Bearer {}", self.token))
    }

    async fn profile(&self) -> RestResult<Profile> {
        execute_json(&self.http, self.req("GET", "profile")).await
    }

    async fn modify(&self, id: &str, add: Vec<&str>, remove: Vec<&str>) -> RestResult<()> {
        if add.is_empty() && remove.is_empty() {
            return Ok(());
        }
        let body = Modify { add_label_ids: add, remove_label_ids: remove };
        execute(&self.http, self.req("POST", &format!("messages/{}/modify", pct(id))).json(&body)).await?;
        Ok(())
    }

    /// Newest messages per folder within `window`.
    async fn initial(&self, folders: &[RemoteFolder], window: &SyncWindow) -> RestResult<Vec<Change>> {
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::new();
        for f in folders {
            let mut fetched = 0;
            let mut token: Option<String> = None;
            while fetched < window.max_per_folder {
                let mut path = format!(
                    "messages?labelIds={}&includeSpamTrash=true&maxResults={}&q={}",
                    pct(&f.id),
                    (window.max_per_folder - fetched).min(PAGE),
                    pct(&format!("after:{}", window.since_unix))
                );
                if let Some(t) = &token {
                    path.push_str(&format!("&pageToken={}", pct(t)));
                }
                let page: ListPage = execute_json(&self.http, self.req("GET", &path)).await?;
                fetched += page.messages.len();
                for m in page.messages {
                    if seen.insert(m.id.clone()) {
                        out.push(Change::Upsert { id: m.id, state: None });
                    }
                }
                token = page.next_page_token;
                if token.is_none() {
                    break;
                }
            }
        }
        Ok(out)
    }

    async fn history(&self, start: &str, folders: &[RemoteFolder], latest: &mut String) -> RestResult<Vec<Change>> {
        let mut out = Vec::new();
        let mut token: Option<String> = None;
        loop {
            let mut path = format!("history?startHistoryId={}", pct(start));
            if let Some(t) = &token {
                path.push_str(&format!("&pageToken={}", pct(t)));
            }
            let page: HistoryPage = match execute_json(&self.http, self.req("GET", &path)).await {
                Err(RestError::Http { status: 404, .. }) => return Err(RestError::CursorExpired),
                r => r?,
            };
            for rec in page.history {
                for w in rec.messages_added.into_iter().chain(rec.labels_added).chain(rec.labels_removed) {
                    let s = w.message.label_ids.as_deref().map(|l| state(l, folders));
                    out.push(Change::Upsert { id: w.message.id, state: s });
                }
                for w in rec.messages_deleted {
                    out.push(Change::Removed { id: w.message.id, folder: None });
                }
            }
            *latest = page.history_id;
            token = page.next_page_token;
            if token.is_none() {
                return Ok(out);
            }
        }
    }
}

impl<H: HttpClient> RemoteMailbox for Gmail<H> {
    async fn account_email(&self) -> RestResult<String> {
        Ok(self.profile().await?.email_address)
    }

    async fn list_folders(&self) -> RestResult<Vec<RemoteFolder>> {
        #[derive(Deserialize)]
        struct Labels {
            #[serde(default)]
            labels: Vec<Label>,
        }
        let labels: Labels = execute_json(&self.http, self.req("GET", "labels")).await?;
        let mut out: Vec<RemoteFolder> = SYSTEM_FOLDERS
            .iter()
            .filter(|(id, _)| labels.labels.iter().any(|l| l.id == *id))
            .map(|(id, name)| RemoteFolder { id: id.to_string(), name: name.to_string() })
            .collect();
        let mut user: Vec<RemoteFolder> = labels
            .labels
            .into_iter()
            .filter(|l| l.kind == "user")
            .map(|l| RemoteFolder { name: local_folder_for_remote(&l.name), id: l.id })
            .collect();
        user.sort_by(|a, b| a.name.cmp(&b.name));
        out.extend(user);
        Ok(out)
    }

    async fn changes(&self, folders: &[RemoteFolder], state: &mut SyncState, window: &SyncWindow) -> RestResult<Vec<Change>> {
        match state.cursors.get(HISTORY).cloned() {
            Some(start) => {
                let mut latest = start.clone();
                let out = self.history(&start, folders, &mut latest).await?;
                state.cursors.insert(HISTORY.into(), latest);
                Ok(out)
            }
            None => {
                // History id first: anything arriving during the listing replays next time.
                let start = self.profile().await?.history_id;
                let out = self.initial(folders, window).await?;
                state.cursors.insert(HISTORY.into(), start);
                Ok(out)
            }
        }
    }

    async fn fetch(&self, id: &str) -> RestResult<Fetched> {
        let m: RawMessage = execute_json(&self.http, self.req("GET", &format!("messages/{}?format=raw", pct(id)))).await?;
        let raw = b64_decode(&m.raw).ok_or_else(|| RestError::Decode(format!("message {id}: raw is not base64url")))?;
        // Every label is reported; the caller keeps those it syncs as folders.
        Ok(Fetched { raw, state: Some(MessageState { flags: flags_from_labels(&m.label_ids), folders: m.label_ids }) })
    }

    async fn set_flags(&self, id: &str, add: Flags, remove: Flags) -> RestResult<()> {
        let (plus, minus) = flag_labels(add, remove);
        self.modify(id, plus, minus).await
    }

    async fn move_message(&self, id: &str, from: &str, to: &str) -> RestResult<()> {
        if to == "TRASH" {
            return self.trash(id, from).await;
        }
        self.modify(id, vec![to], vec![from]).await
    }

    async fn trash(&self, id: &str, _from: &str) -> RestResult<()> {
        execute(&self.http, self.req("POST", &format!("messages/{}/trash", pct(id)))).await?;
        Ok(())
    }

    /// Permanent delete needs the full `https://mail.google.com/` scope, which
    /// Rustbird does not request: Gmail purges its trash after 30 days.
    async fn delete(&self, _id: &str) -> RestResult<()> {
        Ok(())
    }

    async fn send(&self, raw: &[u8], bcc: &[String]) -> RestResult<()> {
        #[derive(Serialize)]
        struct Send {
            raw: String,
        }
        let body = Send { raw: b64_encode(&with_bcc_header(raw, bcc), true) };
        execute(&self.http, self.req("POST", "messages/send").json(&body)).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_util::{block_on, FakeHttp};
    use super::*;

    macro_rules! fx {
        ($name:literal) => {
            include_str!(concat!("../../tests/fixtures/rest/gmail/", $name))
        };
    }

    fn gmail(responses: &[(u16, &str)]) -> Gmail<FakeHttp> {
        Gmail::new(FakeHttp::new(responses), "https://mock.test/", "tok")
    }

    fn window() -> SyncWindow {
        SyncWindow { since_unix: 1_763_000_000, max_per_folder: 50 }
    }

    fn folders() -> Vec<RemoteFolder> {
        block_on(gmail(&[(200, fx!("labels.json"))]).list_folders()).unwrap()
    }

    #[test]
    fn labels_map_to_folders() {
        let g = gmail(&[(200, fx!("labels.json"))]);
        let f = block_on(g.list_folders()).unwrap();
        let pairs: Vec<(&str, &str)> = f.iter().map(|f| (f.id.as_str(), f.name.as_str())).collect();
        assert_eq!(
            pairs,
            [
                ("INBOX", "Inbox"),
                ("SENT", "Sent"),
                ("DRAFT", "Drafts"),
                ("SPAM", "Junk"),
                ("TRASH", "Trash"),
                ("Label_7", "Projects/Rustbird"),
            ]
        );
        assert_eq!(g.http.urls(), ["GET https://mock.test/gmail/v1/users/me/labels"]);
        let auth = &g.http.requests.borrow()[0].headers;
        assert!(auth.contains(&("Authorization", "Bearer tok".into())));
    }

    #[test]
    fn initial_sync_lists_each_folder_and_saves_history_id() {
        let all = folders();
        let g = gmail(&[
            (200, fx!("profile.json")),
            (200, fx!("list_inbox.json")),
            (200, fx!("list_sent.json")),
            (200, fx!("list_label7.json")),
        ]);
        let mut st = SyncState::default();
        let wanted = [all[0].clone(), all[1].clone(), all[5].clone()];
        let changes = block_on(g.changes(&wanted, &mut st, &window())).unwrap();
        let ids: Vec<&str> = changes
            .iter()
            .map(|c| match c {
                Change::Upsert { id, state: None } => id.as_str(),
                other => panic!("unexpected {other:?}"),
            })
            .collect();
        assert_eq!(ids, ["m1", "m2", "m3"], "m1 is in two labels but listed once");
        assert_eq!(st.cursors["history"], "1000");
        let urls = g.http.urls();
        assert_eq!(urls[0], "GET https://mock.test/gmail/v1/users/me/profile");
        assert_eq!(
            urls[1],
            "GET https://mock.test/gmail/v1/users/me/messages?labelIds=INBOX&includeSpamTrash=true&maxResults=50&q=after%3A1763000000"
        );
        assert!(urls[3].contains("labelIds=Label_7"));
    }

    #[test]
    fn incremental_sync_reads_history_adds_label_changes_and_deletes() {
        let all = folders();
        let g = gmail(&[(200, fx!("history.json"))]);
        let mut st = SyncState::default();
        st.cursors.insert("history".into(), "1000".into());
        let changes = block_on(g.changes(&all, &mut st, &window())).unwrap();
        assert_eq!(g.http.urls(), ["GET https://mock.test/gmail/v1/users/me/history?startHistoryId=1000"]);
        assert_eq!(st.cursors["history"], "1004");
        assert_eq!(
            changes,
            [
                Change::Upsert {
                    id: "m4".into(),
                    state: Some(MessageState { folders: vec!["INBOX".into()], flags: Flags::default() })
                },
                Change::Upsert {
                    id: "m1".into(),
                    state: Some(MessageState { folders: vec!["INBOX".into(), "Label_7".into()], flags: Flags::SEEN })
                },
                Change::Upsert {
                    id: "m2".into(),
                    state: Some(MessageState {
                        folders: vec!["INBOX".into()],
                        flags: Flags(Flags::SEEN.0 | Flags::FLAGGED.0)
                    })
                },
                Change::Removed { id: "m3".into(), folder: None },
            ]
        );
    }

    #[test]
    fn expired_history_id_asks_for_full_resync() {
        let g = gmail(&[(404, fx!("error_404.json"))]);
        let mut st = SyncState::default();
        st.cursors.insert("history".into(), "1".into());
        assert_eq!(block_on(g.changes(&[], &mut st, &window())), Err(RestError::CursorExpired));
        assert_eq!(st.cursors["history"], "1", "cursor untouched on failure");
    }

    #[test]
    fn fetch_decodes_base64url_raw_and_labels() {
        let g = gmail(&[(200, fx!("message_m1.json"))]);
        let f = block_on(g.fetch("m1")).unwrap();
        assert_eq!(g.http.urls(), ["GET https://mock.test/gmail/v1/users/me/messages/m1?format=raw"]);
        let text = String::from_utf8(f.raw).unwrap();
        assert!(text.starts_with("From: Charles Babbage <charles@difference.example>\r\n"));
        assert!(text.contains("Subject: Gmail API: engine status\r\n"));
        let s = f.state.unwrap();
        assert_eq!(s.flags, Flags::default(), "UNREAD label means unseen");
        assert_eq!(s.folders, ["UNREAD", "INBOX", "Label_7", "CATEGORY_PERSONAL"]);
    }

    #[test]
    fn flag_and_move_requests() {
        let g = gmail(&[(200, fx!("modify.json")), (200, fx!("modify.json")), (200, "{}")]);
        block_on(g.set_flags("m1", Flags(Flags::SEEN.0 | Flags::FLAGGED.0), Flags::default())).unwrap();
        block_on(g.move_message("m1", "INBOX", "Label_7")).unwrap();
        block_on(g.move_message("m1", "INBOX", "TRASH")).unwrap();
        let reqs = g.http.requests.borrow();
        assert_eq!(reqs[0].url, "https://mock.test/gmail/v1/users/me/messages/m1/modify");
        assert_eq!(
            String::from_utf8_lossy(&reqs[0].body),
            r#"{"addLabelIds":["STARRED"],"removeLabelIds":["UNREAD"]}"#
        );
        assert_eq!(String::from_utf8_lossy(&reqs[1].body), r#"{"addLabelIds":["Label_7"],"removeLabelIds":["INBOX"]}"#);
        assert_eq!(reqs[2].url, "https://mock.test/gmail/v1/users/me/messages/m1/trash");
        assert_eq!(reqs[2].method, "POST");
    }

    #[test]
    fn send_posts_base64url_mime_with_bcc_header() {
        let g = gmail(&[(200, fx!("send.json"))]);
        let raw = b"From: a@gmail.com\r\nTo: b@x.example\r\nSubject: hi?\r\n\r\nbody\r\n";
        block_on(g.send(raw, &["hidden@x.example".into()])).unwrap();
        let req = &g.http.requests.borrow()[0];
        assert_eq!((req.method, req.url.as_str()), ("POST", "https://mock.test/gmail/v1/users/me/messages/send"));
        let body: serde_json::Value = serde_json::from_slice(&req.body).unwrap();
        let sent = b64_decode(body["raw"].as_str().unwrap()).unwrap();
        assert!(sent.starts_with(b"Bcc: hidden@x.example\r\nFrom: a@gmail.com"));
        assert!(!body["raw"].as_str().unwrap().contains('+'));
    }

    #[test]
    fn expired_token_maps_to_reauth() {
        let g = gmail(&[(401, fx!("error_401.json"))]);
        match block_on(g.list_folders()) {
            Err(RestError::ReauthNeeded(m)) => assert!(m.starts_with("Request had invalid authentication credentials")),
            other => panic!("expected reauth, got {other:?}"),
        }
    }

    #[test]
    fn account_email_comes_from_profile() {
        let g = gmail(&[(200, fx!("profile.json"))]);
        assert_eq!(block_on(g.account_email()).unwrap(), "ada.rustbird@gmail.com");
    }
}
