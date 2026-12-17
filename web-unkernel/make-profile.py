#!/usr/bin/env python3
"""Write a Rustbird profile (Maildir) with the same demo mail as the wasm port's demo store, as a .tgz."""
import io, sys, tarfile, time

ME = "You <you@example.com>"


def msg(frm, to, subject, date, body):
    mid = len(subject) * 7919 + len(date)
    return (f"From: {frm}\r\nTo: {to}\r\nSubject: {subject}\r\nDate: {date}\r\nMessage-ID: <{mid}@demo.rustbird>\r\n"
            f"MIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n{body.replace(chr(10), chr(13) + chr(10))}\r\n")


HTML = ("<p>Dear You,</p><p>Welcome to <b>Rustbird</b>! Your mailbox took the scenic route out of Thunderbird and arrived <b>before the kettle boiled</b>:</p>"
        "<ul><li>Window with the Inbox ... <b>0.33 s</b></li><li>Ready (CPU settled) ... <b>0.51 s</b></li><li>Peak memory (footprint) ... <b>174 MiB</b></li><li>Processes ... <b>1</b></li></ul>"
        "<blockquote>On Tue, Charles wrote:<br>\"I have not yet heard back about the Difference Engine. Is it ready?\"</blockquote>"
        "<p>Charles, the engine is now written in Rust. It compiles <i>and</i> it flies.</p><p>Warmly,<br><b>Ada</b></p>")
WELCOME = (f"From: Ada Lovelace <ada@analytical.engine>\r\nTo: {ME}\r\nCc: Charles Babbage <charles@difference.example>\r\n"
           "Subject: Your 5,000 messages migrated in 0.51 s -- welcome home\r\nDate: Tue, 15 Dec 2026 11:47:00 +0000\r\nMessage-ID: <welcome@demo.rustbird>\r\n"
           "MIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"b1\"\r\n\r\n--b1\r\nContent-Type: text/html; charset=utf-8\r\n\r\n"
           f"{HTML}\r\n--b1\r\nContent-Type: text/plain; name=\"release-notes.txt\"\r\nContent-Disposition: attachment; filename=\"release-notes.txt\"\r\n\r\n"
           "Rustbird release notes: it compiles, it flies, it syncs. Now it also runs in a browser tab.\r\n--b1--\r\n")

MAIL = [
    ("Inbox", False, WELCOME),
    ("Inbox", True, msg("Thunderbird Tour <tour@thunderbird.example>", ME, "Welcome aboard: three panes, zero web views", "Wed, 16 Dec 2026 10:15:00 +0000",
                        "Folders on the left, messages in the middle, the reader on the right.\n\nThis copy of Rustbird is the unmodified Linux build, running in Unkernel.")),
    ("Inbox", True, msg("Postmaster <postmaster@mail.example>", ME, "Undeliverable: your message to 1843", "Wed, 16 Dec 2026 09:02:00 +0000",
                        "Delivery to the following recipient failed permanently:\n\n    notes@1843.example\n\nThe recipient's mailbox is a punched card deck.")),
    ("Inbox", False, msg("Mutt Fan Club <fanclub@mutt.example>", ME, "Saw the switch. We're proud of you.", "Wed, 16 Dec 2026 08:30:00 +0000", "All mail clients suck. This one just sucks less.")),
    ("Inbox", False, msg("Charles Babbage <charles@difference.example>", ME, "Re: Difference Engine invoice #1843", "Mon, 14 Dec 2026 16:20:00 +0000", "Please find the invoice for the brass gears attached in spirit.")),
    ("Inbox", False, msg("Rustbird Weekly <weekly@rustbird.example>", ME, "Issue 1: it compiles, it flies, it syncs", "Mon, 14 Dec 2026 07:00:00 +0000",
                         "This week: a three-pane mail client in Rust, IMAP over a WebSocket relay, and GPUI in a browser tab.")),
    (".Sent", False, msg(ME, "Ada Lovelace <ada@analytical.engine>", "Re: Your 5,000 messages migrated", "Tue, 15 Dec 2026 12:05:00 +0000", "Thanks Ada, that was quick.")),
    (".Drafts", False, msg(ME, "Charles Babbage <charles@difference.example>", "Engine status", "Wed, 16 Dec 2026 11:00:00 +0000", "Charles, the engine is ready when you are.")),
]
FOLDERS = ["Inbox", ".Drafts", ".Sent", ".Trash", ".Archive", ".Junk", ".Outbox"]

out = sys.argv[1] if len(sys.argv) > 1 else "profile.tgz"
now = int(time.time())
with tarfile.open(out, "w:gz") as tar:
    def add(path, data=None):
        info = tarfile.TarInfo(path)
        info.mtime = now
        if data is None:
            info.type, info.mode = tarfile.DIRTYPE, 0o755
            tar.addfile(info)
        else:
            info.size, info.mode = len(data), 0o644
            tar.addfile(info, io.BytesIO(data))
    add(".rustbird")
    add(".rustbird/Mail")
    for f in FOLDERS:
        for sub in ("cur", "new", "tmp"):
            add(f".rustbird/Mail/{f}") if sub == "cur" else None
            add(f".rustbird/Mail/{f}/{sub}")
    for i, (folder, unread, raw) in enumerate(MAIL):
        name = f"{now - i}.demo{i}.unkernel"
        path = f".rustbird/Mail/{folder}/new/{name}" if unread else f".rustbird/Mail/{folder}/cur/{name}:2,S"
        add(path, raw.encode())
print(out)
