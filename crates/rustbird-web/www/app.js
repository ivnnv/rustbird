// Owns the network connection; the worker runs the IMAP client and reads bytes from a shared ring.
import { openWisp } from './wisp.js';

const RING_BYTES = 4 << 20;
const IMAPS_PORT = 993;
const form = document.querySelector('form');
const logBox = document.querySelector('#log');
const table = document.querySelector('#mail');
const log = (line) => { logBox.textContent += `${line}\n`; };

form.addEventListener('submit', async (event) => {
  event.preventDefault();
  const host = form.host.value.trim();
  const user = form.user.value.trim();
  const pass = form.pass.value;
  const transport = form.transport.value;
  form.pass.value = '';
  logBox.textContent = '';
  table.innerHTML = '';
  if (!crossOriginIsolated) {
    log('This page is not cross-origin isolated, so it has no SharedArrayBuffer.');
    return;
  }
  // [0] bytes written by the page, [1] bytes read by the worker, [2] connection closed.
  const ctrl = new Int32Array(new SharedArrayBuffer(16));
  const ring = new Uint8Array(new SharedArrayBuffer(RING_BYTES));
  const inbox = feeder(ctrl, ring);
  const started = performance.now();
  try {
    const conn = transport === 'direct'
      ? await openDirect(host, inbox)
      : await openWisp(new URL('/wisp/', location.href).href.replace(/^http/, 'ws'), host, IMAPS_PORT, inbox, log);
    log(`${conn.label} in ${Math.round(performance.now() - started)} ms`);
    const worker = new Worker('worker.js', { type: 'module' });
    worker.onmessage = ({ data }) => {
      if (data.type === 'write') {
        conn.send(data.bytes);
        return;
      }
      log(data.ok ? `IMAP done in ${Math.round(data.ms)} ms (TLS + login + select + fetch)` : `failed: ${data.error}`);
      if (data.ok) show(JSON.parse(data.json));
      conn.close();
      worker.terminate();
    };
    worker.onerror = (e) => log(`worker error: ${e.message}`);
    worker.postMessage({ ctrl: ctrl.buffer, ring: ring.buffer, host, user, pass });
  } catch (error) {
    log(`failed: ${error}`);
    inbox.end();
  }
});

/** Chrome Direct Sockets, only inside an installed Isolated Web App. */
async function openDirect(host, inbox) {
  if (typeof TCPSocket === 'undefined') throw new Error('TCPSocket is missing: install this page as an Isolated Web App, or use Wisp');
  const socket = new TCPSocket(host, IMAPS_PORT);
  const { readable, writable, remoteAddress } = await socket.opened;
  const writer = writable.getWriter();
  (async () => {
    const reader = readable.getReader();
    try {
      for (;;) {
        const { value, done } = await reader.read();
        if (done) break;
        inbox.push(value);
      }
    } catch {}
    inbox.end();
  })();
  return {
    label: `Direct Socket to ${remoteAddress}`,
    send: (bytes) => writer.write(bytes),
    close: () => socket.close().catch(() => {}),
  };
}

/** Copies incoming chunks into the shared ring in order, waiting while the ring is full. */
function feeder(ctrl, ring) {
  const queue = [];
  let ended = false;
  let draining = false;
  const drain = async () => {
    if (draining) return;
    draining = true;
    while (queue.length) {
      const value = queue.shift();
      let offset = 0;
      while (offset < value.length) {
        const written = Atomics.load(ctrl, 0);
        const read = Atomics.load(ctrl, 1);
        const free = ring.length - (written - read);
        if (free === 0) {
          await Atomics.waitAsync(ctrl, 1, read).value;
          continue;
        }
        const n = Math.min(free, value.length - offset);
        const at = written % ring.length;
        const first = Math.min(n, ring.length - at);
        ring.set(value.subarray(offset, offset + first), at);
        ring.set(value.subarray(offset + first, offset + n), 0);
        Atomics.store(ctrl, 0, written + n);
        Atomics.notify(ctrl, 0);
        offset += n;
      }
    }
    draining = false;
    if (ended) {
      Atomics.store(ctrl, 2, 1);
      Atomics.notify(ctrl, 0);
    }
  };
  return {
    push(chunk) {
      queue.push(chunk);
      drain();
    },
    end() {
      ended = true;
      drain();
    },
  };
}

function show(result) {
  log(`server: ${result.greeting.trim()}`);
  log(`Inbox holds ${result.exists} messages, newest ${result.messages.length} below`);
  const rows = result.messages
    .sort((a, b) => (b.uid ?? 0) - (a.uid ?? 0))
    .map((m) => `<tr><td>${esc(m.date)}</td><td>${esc(m.from)}</td><td>${esc(m.subject)}</td></tr>`);
  table.innerHTML = `<tr><th>Date</th><th>From</th><th>Subject</th></tr>${rows.join('')}`;
}

function esc(text) {
  return String(text ?? '').replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' }[c]));
}

if (new URLSearchParams(location.search).has('mock')) {
  const senders = ['GitHub <noreply@github.com>', 'Anna Kowalska <anna@example.com>', 'Revolut <no-reply@revolut.com>', 'Hacker News Digest <digest@hn.example>', 'Mom <mom@example.org>'];
  const subjects = ['[PycKamil/rustbird] New release v0.4.0', 'Dinner on Friday?', 'Your December statement is ready', 'Top stories: Rust in the browser', 'Photos from the weekend', 'Re: invoice #2041', 'Flight check-in is open', 'Your package has shipped'];
  const now = Date.now();
  show({
    greeting: '* OK mock IMAP server ready (no network)',
    exists: 1342,
    messages: Array.from({ length: 20 }, (_, i) => ({
      uid: 1342 - i,
      from: senders[i % senders.length],
      subject: subjects[i % subjects.length],
      date: new Date(now - i * 3.7 * 3600e3).toUTCString(),
    })),
  });
}
