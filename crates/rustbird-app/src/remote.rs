// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
//
// Behaviour modelled on Mozilla Thunderbird's comm-central
// rust/graph_xpcom message sync (MPL-2.0); see NOTICE.

//! Get Messages for REST accounts (Gmail API, Microsoft Graph): push
//! queued local changes, then mirror the provider's folders, messages
//! and flags into a local store through [`LocalMirror`]. Raw messages
//! land in the store unchanged, so reading them uses the same MIME
//! code as IMAP mail.

use rustbird_core::{Flags, FOLDER_TRASH};
use rustbird_proto::rest::{Change, MessageState, RemoteFolder, RemoteMailbox, RestError, RestResult, SyncState, SyncWindow};
use std::collections::HashSet;

/// A local change to a REST account's message, waiting to be pushed.
/// Folder names are local; ids are the provider's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LocalOp {
    Flags { id: String, add: Flags, remove: Flags },
    Move { id: String, from: String, to: String },
    /// Deleted from `folder`; from Trash this is permanent.
    Delete { id: String, folder: String },
}

/// One account's slice of the local store, keyed by provider message id.
pub trait LocalMirror {
    /// Local folders holding message `id`.
    fn folders_of(&self, id: &str) -> Vec<String>;
    fn ensure_folder(&self, name: &str);
    fn insert(&self, folder: &str, id: &str, raw: &[u8], flags: Flags);
    /// Copy the stored message `id` from one local folder to another.
    fn copy(&self, id: &str, from: &str, to: &str);
    fn remove(&self, folder: &str, id: &str);
    fn set_flags(&self, id: &str, flags: Flags);
    fn ids(&self) -> Vec<String>;
    /// Queued local changes, oldest first; returning them removes them from the queue.
    fn take_ops(&self) -> Vec<LocalOp>;
    /// Put back ops that could not be pushed.
    fn requeue(&self, ops: Vec<LocalOp>);
}

/// Per-account state kept between syncs.
#[derive(Clone, Debug, Default)]
pub struct RemoteSync {
    pub folders: Vec<RemoteFolder>,
    pub state: SyncState,
}

impl RemoteSync {
    fn remote_id(&self, local: &str) -> Option<&str> {
        self.folders.iter().find(|f| f.name.eq_ignore_ascii_case(local)).map(|f| f.id.as_str())
    }

    fn local_names(&self, s: &MessageState) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for id in &s.folders {
            if let Some(f) = self.folders.iter().find(|f| &f.id == id) {
                if !out.contains(&f.name) {
                    out.push(f.name.clone());
                }
            }
        }
        out
    }
}

/// Push queued local ops; on the first failure the rest are requeued.
pub async fn push_ops<P: RemoteMailbox, M: LocalMirror>(p: &P, m: &M, st: &RemoteSync) -> RestResult<()> {
    let mut ops = m.take_ops().into_iter();
    while let Some(op) = ops.next() {
        let r = match &op {
            LocalOp::Flags { id, add, remove } => p.set_flags(id, *add, *remove).await,
            LocalOp::Move { id, from, to } => match (st.remote_id(from), st.remote_id(to)) {
                (Some(f), _) if to.eq_ignore_ascii_case(FOLDER_TRASH) => p.trash(id, f).await,
                (Some(f), Some(t)) => p.move_message(id, f, t).await,
                _ => Ok(()),
            },
            LocalOp::Delete { id, folder } => match st.remote_id(folder) {
                _ if folder.eq_ignore_ascii_case(FOLDER_TRASH) => p.delete(id).await,
                Some(f) => p.trash(id, f).await,
                None => Ok(()),
            },
        };
        if let Err(e) = r {
            m.requeue(std::iter::once(op).chain(ops).collect());
            return Err(e);
        }
    }
    Ok(())
}

/// Push local ops, refresh folders, then apply remote changes. Returns
/// the number of messages downloaded.
pub async fn sync_remote<P: RemoteMailbox, M: LocalMirror>(
    p: &P,
    m: &M,
    st: &mut RemoteSync,
    window: &SyncWindow,
) -> RestResult<usize> {
    if !st.folders.is_empty() {
        push_ops(p, m, st).await?;
    }
    st.folders = p.list_folders().await?;
    for f in &st.folders {
        m.ensure_folder(&f.name);
    }
    // Cursors advance only once every change below has been applied.
    let mut next = st.state.clone();
    let mut full = next.cursors.is_empty();
    let changes = match p.changes(&st.folders, &mut next, window).await {
        Err(RestError::CursorExpired) => {
            next = SyncState::default();
            full = true;
            p.changes(&st.folders, &mut next, window).await?
        }
        r => r?,
    };
    let stale: HashSet<String> = if full { m.ids().into_iter().collect() } else { HashSet::new() };
    let mut seen = HashSet::new();
    let mut new = 0;
    for c in changes {
        match c {
            Change::Upsert { id, state } => {
                seen.insert(id.clone());
                new += apply_upsert(p, m, st, &id, state).await?;
            }
            Change::Removed { id, folder: None } => {
                for f in m.folders_of(&id) {
                    m.remove(&f, &id);
                }
            }
            Change::Removed { id, folder: Some(fid) } => {
                if let Some(f) = st.folders.iter().find(|f| f.id == fid) {
                    m.remove(&f.name, &id);
                }
            }
        }
    }
    // After a full resync, whatever the provider no longer lists is gone.
    for id in stale.difference(&seen) {
        for f in m.folders_of(id) {
            m.remove(&f, id);
        }
    }
    st.state = next;
    Ok(new)
}

async fn apply_upsert<P: RemoteMailbox, M: LocalMirror>(
    p: &P,
    m: &M,
    st: &RemoteSync,
    id: &str,
    state: Option<MessageState>,
) -> RestResult<usize> {
    let local = m.folders_of(id);
    if let Some(s) = &state {
        if local.is_empty() && st.local_names(s).is_empty() {
            return Ok(0);
        }
    }
    if local.is_empty() {
        let fetched = p.fetch(id).await?;
        let Some(s) = fetched.state.or(state) else { return Ok(0) };
        let names = st.local_names(&s);
        for n in &names {
            m.insert(n, id, &fetched.raw, s.flags);
        }
        return Ok(usize::from(!names.is_empty()));
    }
    let s = match state {
        Some(s) => s,
        None => match p.fetch(id).await?.state {
            Some(s) => s,
            None => return Ok(0),
        },
    };
    let wanted = st.local_names(&s);
    if let Some(src) = local.first() {
        for n in wanted.iter().filter(|n| !local.contains(n)) {
            m.copy(id, src, n);
        }
    }
    for n in local.iter().filter(|n| !wanted.contains(n)) {
        m.remove(n, id);
    }
    m.set_flags(id, s.flags);
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustbird_proto::rest::Fetched;
    use std::cell::RefCell;

    fn block_on<F: std::future::Future>(fut: F) -> F::Output {
        let mut fut = std::pin::pin!(fut);
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        match fut.as_mut().poll(&mut cx) {
            std::task::Poll::Ready(v) => v,
            std::task::Poll::Pending => panic!("fake I/O never pends"),
        }
    }

    #[derive(Default)]
    struct Fake {
        changes: RefCell<Vec<RestResult<Vec<Change>>>>,
        calls: RefCell<Vec<String>>,
        fail_fetch: std::cell::Cell<bool>,
    }

    fn st(folders: &[&str], flags: Flags) -> Option<MessageState> {
        Some(MessageState { folders: folders.iter().map(|s| s.to_string()).collect(), flags })
    }

    impl RemoteMailbox for Fake {
        async fn account_email(&self) -> RestResult<String> {
            Ok("me@x".into())
        }
        async fn list_folders(&self) -> RestResult<Vec<RemoteFolder>> {
            Ok(vec![
                RemoteFolder { id: "IN".into(), name: "Inbox".into() },
                RemoteFolder { id: "L1".into(), name: "Work".into() },
                RemoteFolder { id: "TR".into(), name: "Trash".into() },
            ])
        }
        async fn changes(&self, _: &[RemoteFolder], state: &mut SyncState, _: &SyncWindow) -> RestResult<Vec<Change>> {
            state.cursors.insert("c".into(), "1".into());
            self.changes.borrow_mut().remove(0)
        }
        async fn fetch(&self, id: &str) -> RestResult<Fetched> {
            self.calls.borrow_mut().push(format!("fetch {id}"));
            if self.fail_fetch.take() {
                return Err(RestError::Decode("boom".into()));
            }
            Ok(Fetched { raw: format!("Subject: {id}\r\n\r\n").into_bytes(), state: st(&["IN", "L1", "UNREAD"], Flags::default()) })
        }
        async fn set_flags(&self, id: &str, add: Flags, remove: Flags) -> RestResult<()> {
            self.calls.borrow_mut().push(format!("flags {id} +{} -{}", add.0, remove.0));
            Ok(())
        }
        async fn move_message(&self, id: &str, from: &str, to: &str) -> RestResult<()> {
            self.calls.borrow_mut().push(format!("move {id} {from}->{to}"));
            Ok(())
        }
        async fn trash(&self, id: &str, from: &str) -> RestResult<()> {
            self.calls.borrow_mut().push(format!("trash {id} {from}"));
            Err(RestError::ReauthNeeded("expired".into()))
        }
        async fn delete(&self, id: &str) -> RestResult<()> {
            self.calls.borrow_mut().push(format!("delete {id}"));
            Ok(())
        }
        async fn send(&self, _: &[u8], _: &[String]) -> RestResult<()> {
            Ok(())
        }
    }

    #[derive(Default)]
    struct Mirror {
        rows: RefCell<Vec<(String, String, Flags)>>,
        folders: RefCell<Vec<String>>,
        ops: RefCell<Vec<LocalOp>>,
    }

    impl LocalMirror for Mirror {
        fn folders_of(&self, id: &str) -> Vec<String> {
            self.rows.borrow().iter().filter(|r| r.1 == id).map(|r| r.0.clone()).collect()
        }
        fn ensure_folder(&self, name: &str) {
            self.folders.borrow_mut().push(name.into());
        }
        fn insert(&self, folder: &str, id: &str, _raw: &[u8], flags: Flags) {
            self.rows.borrow_mut().push((folder.into(), id.into(), flags));
        }
        fn copy(&self, id: &str, _from: &str, to: &str) {
            let f = self.rows.borrow().iter().find(|r| r.1 == id).unwrap().2;
            self.insert(to, id, b"", f);
        }
        fn remove(&self, folder: &str, id: &str) {
            self.rows.borrow_mut().retain(|r| !(r.0 == folder && r.1 == id));
        }
        fn set_flags(&self, id: &str, flags: Flags) {
            for r in self.rows.borrow_mut().iter_mut().filter(|r| r.1 == id) {
                r.2 = flags;
            }
        }
        fn ids(&self) -> Vec<String> {
            self.rows.borrow().iter().map(|r| r.1.clone()).collect()
        }
        fn take_ops(&self) -> Vec<LocalOp> {
            std::mem::take(&mut *self.ops.borrow_mut())
        }
        fn requeue(&self, ops: Vec<LocalOp>) {
            *self.ops.borrow_mut() = ops;
        }
    }

    fn window() -> SyncWindow {
        SyncWindow { since_unix: 0, max_per_folder: 10 }
    }

    fn rows(m: &Mirror) -> Vec<(String, String, u32)> {
        let mut r: Vec<_> = m.rows.borrow().iter().map(|r| (r.0.clone(), r.1.clone(), r.2 .0)).collect();
        r.sort();
        r
    }

    #[test]
    fn first_sync_fetches_into_every_label_folder() {
        let p = Fake::default();
        p.changes.borrow_mut().push(Ok(vec![Change::Upsert { id: "m1".into(), state: None }]));
        let m = Mirror::default();
        let mut s = RemoteSync::default();
        assert_eq!(block_on(sync_remote(&p, &m, &mut s, &window())), Ok(1));
        assert_eq!(*m.folders.borrow(), ["Inbox", "Work", "Trash"]);
        assert_eq!(rows(&m), [("Inbox".into(), "m1".into(), 0), ("Work".into(), "m1".into(), 0)]);
    }

    #[test]
    fn later_changes_move_flag_and_remove_without_refetching() {
        let p = Fake::default();
        p.changes.borrow_mut().extend([
            Ok(vec![Change::Upsert { id: "m1".into(), state: None }, Change::Upsert { id: "m2".into(), state: None }]),
            Ok(vec![
                Change::Upsert { id: "m1".into(), state: st(&["L1"], Flags::SEEN) },
                Change::Removed { id: "m2".into(), folder: Some("L1".into()) },
                Change::Upsert { id: "m3".into(), state: st(&["CATEGORY_SOCIAL"], Flags::default()) },
            ]),
        ]);
        let m = Mirror::default();
        let mut s = RemoteSync::default();
        block_on(sync_remote(&p, &m, &mut s, &window())).unwrap();
        assert_eq!(block_on(sync_remote(&p, &m, &mut s, &window())), Ok(0));
        assert_eq!(rows(&m), [("Inbox".into(), "m2".into(), 0), ("Work".into(), "m1".into(), Flags::SEEN.0)]);
        assert_eq!(*p.calls.borrow(), ["fetch m1", "fetch m2"], "m3 is in no synced folder");
    }

    #[test]
    fn expired_cursor_resyncs_and_drops_what_is_gone() {
        let p = Fake::default();
        p.changes.borrow_mut().extend([
            Ok(vec![Change::Upsert { id: "m1".into(), state: None }, Change::Upsert { id: "m2".into(), state: None }]),
            Err(RestError::CursorExpired),
            Ok(vec![Change::Upsert { id: "m2".into(), state: st(&["IN"], Flags::SEEN) }]),
        ]);
        let m = Mirror::default();
        let mut s = RemoteSync::default();
        block_on(sync_remote(&p, &m, &mut s, &window())).unwrap();
        block_on(sync_remote(&p, &m, &mut s, &window())).unwrap();
        assert_eq!(rows(&m), [("Inbox".into(), "m2".into(), Flags::SEEN.0)]);
    }

    #[test]
    fn failed_fetch_keeps_cursors_so_the_next_sync_redelivers() {
        let p = Fake::default();
        let up = || Ok(vec![Change::Upsert { id: "m1".into(), state: None }]);
        p.changes.borrow_mut().extend([up(), up()]);
        p.fail_fetch.set(true);
        let m = Mirror::default();
        let mut s = RemoteSync::default();
        assert!(block_on(sync_remote(&p, &m, &mut s, &window())).is_err());
        assert_eq!(s.state, SyncState::default());
        assert_eq!(block_on(sync_remote(&p, &m, &mut s, &window())), Ok(1));
        assert_eq!(s.state.cursors.len(), 1);
        assert_eq!(rows(&m).len(), 2);
    }

    #[test]
    fn queued_ops_push_in_order_and_requeue_after_a_failure() {
        let p = Fake::default();
        p.changes.borrow_mut().push(Ok(vec![]));
        let m = Mirror::default();
        let mut s = RemoteSync::default();
        block_on(sync_remote(&p, &m, &mut s, &window())).unwrap();
        m.ops.borrow_mut().extend([
            LocalOp::Flags { id: "m1".into(), add: Flags::SEEN, remove: Flags::default() },
            LocalOp::Move { id: "m1".into(), from: "Inbox".into(), to: "Work".into() },
            LocalOp::Delete { id: "m1".into(), folder: "Trash".into() },
            LocalOp::Move { id: "m2".into(), from: "Inbox".into(), to: "Trash".into() },
            LocalOp::Flags { id: "m3".into(), add: Flags::FLAGGED, remove: Flags::default() },
        ]);
        let err = block_on(sync_remote(&p, &m, &mut s, &window()));
        assert_eq!(err, Err(RestError::ReauthNeeded("expired".into())));
        assert_eq!(*p.calls.borrow(), ["flags m1 +1 -0", "move m1 IN->L1", "delete m1", "trash m2 IN"]);
        assert_eq!(m.ops.borrow().len(), 2, "the failed trash and the op after it stay queued");
    }
}
