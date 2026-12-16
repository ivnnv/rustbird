// Runs the blocking IMAP client; socket reads wait on the shared ring the page fills.
import init, { inbox_headers } from './pkg/rustbird_web.js';

const WAIT_MS = 60_000;

self.onmessage = async ({ data }) => {
  const ctrl = new Int32Array(data.ctrl);
  const ring = new Uint8Array(data.ring);

  self.rb_sock_write = (bytes) => self.postMessage({ type: 'write', bytes: bytes.slice() });
  self.rb_sock_read = (max) => {
    for (;;) {
      const written = Atomics.load(ctrl, 0);
      const read = Atomics.load(ctrl, 1);
      if (written > read) {
        const n = Math.min(max, written - read);
        const out = new Uint8Array(n);
        const at = read % ring.length;
        const first = Math.min(n, ring.length - at);
        out.set(ring.subarray(at, at + first), 0);
        out.set(ring.subarray(0, n - first), first);
        Atomics.store(ctrl, 1, read + n);
        Atomics.notify(ctrl, 1);
        return out;
      }
      if (Atomics.load(ctrl, 2)) return new Uint8Array(0);
      if (Atomics.wait(ctrl, 0, written, WAIT_MS) === 'timed-out') return new Uint8Array(0);
    }
  };

  await init();
  const started = performance.now();
  try {
    const json = inbox_headers(data.host, data.user, data.pass, 20);
    self.postMessage({ type: 'done', ok: true, json, ms: performance.now() - started });
  } catch (error) {
    self.postMessage({ type: 'done', ok: false, error: String(error), ms: performance.now() - started });
  }
};
