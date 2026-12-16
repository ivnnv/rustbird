// Local dev server plus a Wisp v1 relay at /wisp/ for IMAPS only: bun crates/rustbird-web/serve.ts
import type { Socket } from 'bun';

const root = new URL('./www/', import.meta.url).pathname;
const port = Number(process.env.PORT ?? 8455);
const ALLOWED_PORTS = new Set([993]);
const BUFFER = 128;
const T_CONNECT = 1, T_DATA = 2, T_CONTINUE = 3, T_CLOSE = 4;
const R_NORMAL = 0x02, R_INVALID = 0x41, R_UNREACHABLE = 0x42, R_BLOCKED = 0x48;

type Stream = { socket?: Promise<Socket<unknown>>; received: number };
type Session = { streams: Map<number, Stream> };

function packet(type: number, id: number, payload: Uint8Array) {
  const out = new Uint8Array(5 + payload.length);
  out[0] = type;
  new DataView(out.buffer).setUint32(1, id, true);
  out.set(payload, 5);
  return out;
}
const u32 = (n: number) => {
  const b = new Uint8Array(4);
  new DataView(b.buffer).setUint32(0, n, true);
  return b;
};

Bun.serve<Session, never>({
  hostname: '127.0.0.1',
  port,
  async fetch(request, server) {
    let path = decodeURIComponent(new URL(request.url).pathname);
    if (path === '/wisp/') {
      const self = `127.0.0.1:${port}`;
      if (request.headers.get('host') !== self || request.headers.get('origin') !== `http://${self}`) {
        return new Response('forbidden origin', { status: 403 });
      }
      return server.upgrade(request, { data: { streams: new Map() } })
        ? undefined
        : new Response('expected a WebSocket', { status: 400 });
    }
    if (path.endsWith('/')) path += 'index.html';
    if (path.includes('..')) return new Response('bad path', { status: 400 });
    const file = Bun.file(root + path.slice(1));
    if (!(await file.exists())) return new Response('not found', { status: 404 });
    const type = path.endsWith('.webmanifest') ? 'application/manifest+json' : file.type;
    return new Response(file, {
      headers: {
        'content-type': type,
        'cross-origin-opener-policy': 'same-origin',
        'cross-origin-embedder-policy': 'require-corp',
        'cross-origin-resource-policy': 'same-origin',
        'cache-control': 'no-store',
      },
    });
  },
  websocket: {
    open(ws) {
      ws.send(packet(T_CONTINUE, 0, u32(BUFFER)));
    },
    message(ws, message) {
      if (typeof message === 'string') return;
      const bytes = new Uint8Array(message);
      const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
      const type = bytes[0];
      const id = view.getUint32(1, true);
      const streams = ws.data.streams;
      const close = (reason: number) => {
        streams.delete(id);
        ws.send(packet(T_CLOSE, id, Uint8Array.of(reason)));
      };
      if (type === T_CONNECT) {
        const target = new TextDecoder().decode(bytes.subarray(8));
        const targetPort = view.getUint16(6, true);
        if (bytes[5] !== 1) return close(R_INVALID);
        if (!ALLOWED_PORTS.has(targetPort)) return close(R_BLOCKED);
        console.log(`wisp: stream ${id} to ${target}:${targetPort}`);
        const stream: Stream = { received: 0 };
        stream.socket = Bun.connect({
          hostname: target,
          port: targetPort,
          socket: {
            data: (_s, data) => ws.send(packet(T_DATA, id, data)),
            close: () => streams.has(id) && close(R_NORMAL),
            error: () => streams.has(id) && close(R_UNREACHABLE),
          },
        });
        stream.socket.catch(() => streams.has(id) && close(R_UNREACHABLE));
        streams.set(id, stream);
      } else if (type === T_DATA) {
        const stream = streams.get(id);
        if (!stream?.socket) return;
        const payload = bytes.slice(5);
        stream.socket.then((s) => s.write(payload)).catch(() => {});
        stream.received += 1;
        if (stream.received % (BUFFER / 2) === 0) ws.send(packet(T_CONTINUE, id, u32(BUFFER)));
      } else if (type === T_CLOSE) {
        streams.get(id)?.socket?.then((s) => s.end()).catch(() => {});
        streams.delete(id);
      }
    },
    close(ws) {
      for (const stream of ws.data.streams.values()) stream.socket?.then((s) => s.end()).catch(() => {});
      ws.data.streams.clear();
    },
  },
});
console.log(`rustbird-web on http://127.0.0.1:${port}, Wisp relay at ws://127.0.0.1:${port}/wisp/ (port 993 only)`);
