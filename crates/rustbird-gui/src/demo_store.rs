//! In-memory mailbox with the Store methods the GUI calls (browser build): demo mail until a
//! Gmail API or Microsoft Graph account syncs into it.

use rustbird_app::remote::{LocalMirror, LocalOp};
use rustbird_core::*;
use rustbird_store::{StoreError, StoreResult};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

struct Entry {
    folder: String,
    id: String,
    flags: Flags,
    raw: Arc<[u8]>,
    /// (account id, provider message id) of mail synced from a REST account.
    remote: Option<(String, String)>,
}

#[derive(Clone)]
pub struct Store {
    mail: Arc<Mutex<Vec<Entry>>>,
    folders: Arc<Mutex<Vec<String>>>,
    /// Local changes to REST mail, per account, waiting to be pushed.
    ops: Arc<Mutex<Vec<(String, LocalOp)>>>,
}

const FOLDERS: [&str; 7] = [
    FOLDER_INBOX,
    FOLDER_DRAFTS,
    FOLDER_SENT,
    FOLDER_TRASH,
    FOLDER_ARCHIVE,
    FOLDER_JUNK,
    FOLDER_OUTBOX,
];

impl Store {
    pub fn new(_root: impl Into<PathBuf>) -> Self {
        let store = Store {
            mail: Arc::default(),
            folders: Arc::new(Mutex::new(FOLDERS.iter().map(|f| f.to_string()).collect())),
            ops: Arc::default(),
        };
        for (i, (folder, unread, raw)) in demo_messages().into_iter().enumerate() {
            let flags = if unread { Flags::default() } else { Flags::SEEN };
            store.push(folder, format!("demo{i}"), flags, raw.into_bytes());
        }
        store
    }

    fn push(&self, folder: &str, id: String, flags: Flags, raw: Vec<u8>) {
        self.mail.lock().unwrap().push(Entry { folder: folder.to_string(), id, flags, raw: raw.into(), remote: None });
    }

    pub fn add_message(&self, folder: &str, raw: &[u8], flags: Flags) -> String {
        let id = format!("local{}", self.mail.lock().unwrap().len());
        let _ = self.create_folder(folder);
        self.push(folder, id.clone(), flags, raw.to_vec());
        id
    }

    fn with<T>(&self, folder: &str, id: &str, f: impl FnOnce(&mut Entry) -> T) -> StoreResult<T> {
        let mut mail = self.mail.lock().unwrap();
        mail.iter_mut()
            .find(|e| e.folder.eq_ignore_ascii_case(folder) && e.id == id)
            .map(f)
            .ok_or_else(|| StoreError::NotFound(format!("{folder}#{id}")))
    }

    fn meta(e: &Entry) -> MessageMeta {
        let mut meta = rustbird_mime::parse_message_meta(&e.raw).meta();
        meta.id = e.id.clone();
        meta.folder = Arc::from(e.folder.as_str());
        meta.flags = e.flags;
        meta.size = e.raw.len() as u64;
        meta.has_attachments = rustbird_mime::parse_message_lazy_attachments(&e.raw).attachments.len() > 0;
        meta
    }

    pub fn init(&self) -> StoreResult<()> {
        Ok(())
    }

    pub fn folder_exists(&self, name: &str) -> bool {
        self.folders.lock().unwrap().iter().any(|f| f.eq_ignore_ascii_case(name))
    }

    pub fn create_folder(&self, name: &str) -> StoreResult<()> {
        if !self.folder_exists(name) {
            self.folders.lock().unwrap().push(name.to_string());
        }
        Ok(())
    }

    pub fn list_folders(&self) -> StoreResult<Vec<String>> {
        Ok(self.folders.lock().unwrap().clone())
    }

    pub fn folder_stats(&self, folder: &str) -> StoreResult<(usize, usize)> {
        let mail = self.mail.lock().unwrap();
        let rows = mail.iter().filter(|e| e.folder.eq_ignore_ascii_case(folder));
        let (mut total, mut unread) = (0, 0);
        for e in rows {
            total += 1;
            unread += usize::from(e.flags.is_unread());
        }
        Ok((total, unread))
    }

    pub fn list_messages(&self, folder: &str) -> StoreResult<Vec<MessageMeta>> {
        let mail = self.mail.lock().unwrap();
        let mut out: Vec<MessageMeta> =
            mail.iter().filter(|e| e.folder.eq_ignore_ascii_case(folder)).map(Self::meta).collect();
        out.sort_by_key(|m| std::cmp::Reverse(m.effective_date()));
        Ok(out)
    }

    pub fn search_folder(&self, folder: &str, q: &SearchQuery) -> StoreResult<Vec<MessageMeta>> {
        Ok(self.list_messages(folder)?.into_iter().filter(|m| q.matches_meta_lenient(m)).collect())
    }

    pub fn read_message(&self, folder: &str, id: &str) -> StoreResult<Message> {
        self.with(folder, id, |e| {
            let mut m = rustbird_mime::parse_message_lazy_attachments(&e.raw);
            m.id = e.id.clone();
            m.folder = e.folder.clone();
            m.flags = e.flags;
            m.size = e.raw.len() as u64;
            m
        })
    }

    pub fn read_attachment(&self, folder: &str, id: &str, part_index: usize) -> StoreResult<Attachment> {
        let raw = self.with(folder, id, |e| e.raw.clone())?;
        rustbird_mime::parse_attachment(&raw, part_index)
            .ok_or_else(|| StoreError::NotFound(format!("attachment {part_index} in {folder}#{id}")))
    }

    pub fn toggle_flags(&self, folder: &str, id: &str, mask: Flags) -> StoreResult<Flags> {
        let flags = self.with(folder, id, |e| {
            e.flags.toggle(mask);
            e.flags
        })?;
        self.flags_changed(folder, id, mask, flags);
        Ok(flags)
    }

    pub fn add_flags(&self, folder: &str, id: &str, mask: Flags) -> StoreResult<Flags> {
        let flags = self.with(folder, id, |e| {
            e.flags.insert(mask);
            e.flags
        })?;
        self.flags_changed(folder, id, mask, flags);
        Ok(flags)
    }

    /// Mirror a flag change onto the other label copies of REST mail and queue it for the server.
    fn flags_changed(&self, folder: &str, id: &str, mask: Flags, flags: Flags) {
        let Ok(Some((acct, rid))) = self.with(folder, id, |e| e.remote.clone()) else { return };
        for e in self.mail.lock().unwrap().iter_mut() {
            if e.remote.as_ref().is_some_and(|(a, r)| a == &acct && r == &rid) {
                e.flags = Flags((e.flags.0 & !mask.0) | (flags.0 & mask.0));
            }
        }
        let (mut add, mut remove) = (Flags::default(), Flags::default());
        for bit in [Flags::SEEN, Flags::FLAGGED] {
            if mask.contains(bit) {
                if flags.contains(bit) { add.insert(bit) } else { remove.insert(bit) }
            }
        }
        self.queue(acct, LocalOp::Flags { id: rid, add, remove });
    }

    fn queue(&self, account: String, op: LocalOp) {
        self.ops.lock().unwrap().push((account, op));
        crate::web_mail::push_soon(self.clone());
    }

    pub fn move_message(&self, from: &str, id: &str, to: &str) -> StoreResult<()> {
        self.create_folder(to)?;
        // Gmail mail can already sit in `to` under another label: drop the source copy then.
        let dup = !from.eq_ignore_ascii_case(to) && self.with(to, id, |_| ()).is_ok();
        let remote = self.with(from, id, |e| {
            if !dup {
                e.folder = to.to_string();
            }
            e.remote.clone()
        })?;
        if dup {
            self.mail.lock().unwrap().retain(|e| !(e.folder.eq_ignore_ascii_case(from) && e.id == id));
        }
        if let Some((acct, rid)) = remote {
            self.queue(acct, LocalOp::Move { id: rid, from: from.to_string(), to: to.to_string() });
        }
        Ok(())
    }

    pub fn delete_message(&self, folder: &str, id: &str) -> StoreResult<()> {
        if folder.eq_ignore_ascii_case(FOLDER_TRASH) {
            let remote = self.with(folder, id, |e| e.remote.clone())?;
            self.mail.lock().unwrap().retain(|e| !(e.folder.eq_ignore_ascii_case(folder) && e.id == id));
            if let Some((acct, rid)) = remote {
                self.queue(acct, LocalOp::Delete { id: rid, folder: folder.to_string() });
            }
            Ok(())
        } else {
            self.move_message(folder, id, FOLDER_TRASH)
        }
    }

    /// Drop the seeded demo mail (once a real account has synced).
    pub fn drop_demo(&self) {
        self.mail.lock().unwrap().retain(|e| e.remote.is_some() || !e.id.starts_with("demo"));
    }

    /// Accounts with local changes waiting to be pushed.
    pub fn accounts_with_ops(&self) -> Vec<String> {
        let mut out: Vec<String> = self.ops.lock().unwrap().iter().map(|(a, _)| a.clone()).collect();
        out.dedup();
        out
    }

    /// The part of the store that mirrors REST account `account`.
    pub fn mirror(&self, account: &str) -> AccountMirror {
        AccountMirror { store: self.clone(), account: account.to_string() }
    }

    pub fn mark_junk(&self, _profile_dir: &Path, folder: &str, id: &str) -> StoreResult<(u32, u32)> {
        self.move_message(folder, id, FOLDER_JUNK).map(|_| (0, 0))
    }

    pub fn mark_not_junk(&self, _profile_dir: &Path, folder: &str, id: &str) -> StoreResult<(u32, u32)> {
        self.move_message(folder, id, FOLDER_INBOX).map(|_| (0, 0))
    }

    pub fn import_mbox(&self, _folder: &str, _data: &[u8]) -> StoreResult<usize> {
        Err(StoreError::Invalid("import is not available in the browser demo".into()))
    }

    pub fn export_mbox(&self, _folder: &str) -> StoreResult<Vec<u8>> {
        Err(StoreError::Invalid("export is not available in the browser demo".into()))
    }
}

pub struct AccountMirror {
    store: Store,
    account: String,
}

impl AccountMirror {
    fn is(&self, e: &Entry, id: &str) -> bool {
        e.remote.as_ref().is_some_and(|(a, r)| a == &self.account && r == id)
    }
}

impl LocalMirror for AccountMirror {
    fn folders_of(&self, id: &str) -> Vec<String> {
        self.store.mail.lock().unwrap().iter().filter(|e| self.is(e, id)).map(|e| e.folder.clone()).collect()
    }

    fn ensure_folder(&self, name: &str) {
        let _ = self.store.create_folder(name);
    }

    fn insert(&self, folder: &str, id: &str, raw: &[u8], flags: Flags) {
        let local = format!("{}:{}", self.account, id);
        let remote = Some((self.account.clone(), id.to_string()));
        self.store.mail.lock().unwrap().push(Entry { folder: folder.to_string(), id: local, flags, raw: raw.into(), remote });
    }

    fn copy(&self, id: &str, from: &str, to: &str) {
        let mut mail = self.store.mail.lock().unwrap();
        let Some(e) = mail.iter().find(|e| self.is(e, id) && e.folder == from) else { return };
        let copy = Entry { folder: to.to_string(), id: e.id.clone(), flags: e.flags, raw: e.raw.clone(), remote: e.remote.clone() };
        mail.push(copy);
    }

    fn remove(&self, folder: &str, id: &str) {
        self.store.mail.lock().unwrap().retain(|e| !(self.is(e, id) && e.folder.eq_ignore_ascii_case(folder)));
    }

    fn set_flags(&self, id: &str, flags: Flags) {
        for e in self.store.mail.lock().unwrap().iter_mut().filter(|e| self.is(e, id)) {
            e.flags = flags;
        }
    }

    fn ids(&self) -> Vec<String> {
        let mail = self.store.mail.lock().unwrap();
        let mut ids: Vec<String> = mail.iter().filter_map(|e| e.remote.as_ref().filter(|(a, _)| a == &self.account).map(|(_, r)| r.clone())).collect();
        ids.dedup();
        ids
    }

    fn take_ops(&self) -> Vec<LocalOp> {
        let mut all = self.store.ops.lock().unwrap();
        let (mine, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut *all).into_iter().partition(|(a, _)| a == &self.account);
        *all = rest;
        mine.into_iter().map(|(_, op)| op).collect()
    }

    fn requeue(&self, ops: Vec<LocalOp>) {
        let mut all = self.store.ops.lock().unwrap();
        let mut ops: Vec<_> = ops.into_iter().map(|op| (self.account.clone(), op)).collect();
        ops.append(&mut all);
        *all = ops;
    }
}

fn demo_messages() -> Vec<(&'static str, bool, String)> {
    let msg = |from: &str, to: &str, subject: &str, date: &str, body: &str| {
        format!(
            "From: {from}\r\nTo: {to}\r\nSubject: {subject}\r\nDate: {date}\r\nMessage-ID: <{}@demo.rustbird>\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n{}\r\n",
            subject.len() * 7919 + date.len(),
            body.replace('\n', "\r\n")
        )
    };
    let me = "You <you@example.com>";
    let welcome = format!(
        "From: Ada Lovelace <ada@analytical.engine>\r\nTo: {me}\r\nCc: Charles Babbage <charles@difference.example>\r\nSubject: Your 5,000 messages migrated in 0.51 s -- welcome home\r\nDate: Tue, 15 Dec 2026 11:47:00 +0000\r\nMessage-ID: <welcome@demo.rustbird>\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"b1\"\r\n\r\n--b1\r\nContent-Type: text/html; charset=utf-8\r\n\r\n{}\r\n--b1\r\nContent-Type: text/plain; name=\"release-notes.txt\"\r\nContent-Disposition: attachment; filename=\"release-notes.txt\"\r\n\r\nRustbird release notes: it compiles, it flies, it syncs. Now it also runs in a browser tab.\r\n--b1--\r\n",
        "<p>Dear You,</p><p>Welcome to <b>Rustbird</b>! Your mailbox took the scenic route out of Thunderbird and arrived <b>before the kettle boiled</b>:</p><ul><li>Window with the Inbox ... <b>0.33 s</b></li><li>Ready (CPU settled) ... <b>0.51 s</b></li><li>Peak memory (footprint) ... <b>174 MiB</b></li><li>Processes ... <b>1</b></li></ul><blockquote>On Tue, Charles wrote:<br>\"I have not yet heard back about the Difference Engine. Is it ready?\"</blockquote><p>Charles, the engine is now written in Rust. It compiles <i>and</i> it flies.</p><p>Warmly,<br><b>Ada</b></p>"
    );
    vec![
        (FOLDER_INBOX, false, welcome),
        (FOLDER_INBOX, true, msg("Thunderbird Tour <tour@thunderbird.example>", me, "Welcome aboard: three panes, zero web views", "Wed, 16 Dec 2026 10:15:00 +0000", "Folders on the left, messages in the middle, the reader on the right.\n\nThis copy of Rustbird is running in your browser, compiled to WebAssembly.")),
        (FOLDER_INBOX, true, msg("Postmaster <postmaster@mail.example>", me, "Undeliverable: your message to 1843", "Wed, 16 Dec 2026 09:02:00 +0000", "Delivery to the following recipient failed permanently:\n\n    notes@1843.example\n\nThe recipient's mailbox is a punched card deck.")),
        (FOLDER_INBOX, false, msg("Mutt Fan Club <fanclub@mutt.example>", me, "Saw the switch. We're proud of you.", "Wed, 16 Dec 2026 08:30:00 +0000", "All mail clients suck. This one just sucks less.")),
        (FOLDER_INBOX, false, msg("Charles Babbage <charles@difference.example>", me, "Re: Difference Engine invoice #1843", "Mon, 14 Dec 2026 16:20:00 +0000", "Please find the invoice for the brass gears attached in spirit.")),
        (FOLDER_INBOX, false, msg("Rustbird Weekly <weekly@rustbird.example>", me, "Issue 1: it compiles, it flies, it syncs", "Mon, 14 Dec 2026 07:00:00 +0000", "This week: a three-pane mail client in Rust, IMAP over a WebSocket relay, and GPUI in a browser tab.")),
        (FOLDER_SENT, false, msg(me, "Ada Lovelace <ada@analytical.engine>", "Re: Your 5,000 messages migrated", "Tue, 15 Dec 2026 12:05:00 +0000", "Thanks Ada, that was quick.")),
        (FOLDER_DRAFTS, false, msg(me, "Charles Babbage <charles@difference.example>", "Engine status", "Wed, 16 Dec 2026 11:00:00 +0000", "Charles, the engine is ready when you are.")),
    ]
}
