// Minimal Wisp v1 client (https://github.com/MercuryWorkshop/wisp-protocol): one TCP stream over a WebSocket.
const T_CONNECT = 1;
const T_DATA = 2;
const T_CONTINUE = 3;
const T_CLOSE = 4;
const STREAM_TCP = 1;
const STREAM_ID = 1;
const MAX_PAYLOAD = 65536 - 5;

function packet(type, id, payload) {
  const out = new Uint8Array(5 + payload.length);
  out[0] = type;
  new DataView(out.buffer).setUint32(1, id, true);
  out.set(payload, 5);
  return out;
}

/** Opens `host:port` through the Wisp server at `url`; incoming bytes go to `inbox.push`. */
export function openWisp(url, host, port, inbox, log) {
  return new Promise((resolve, reject) => {
    const ws = new WebSocket(url);
    ws.binaryType = 'arraybuffer';
    let credit = 0;
    let opened = false;
    const waiting = [];

    const flush = () => {
      while (waiting.length && credit > 0) {
        ws.send(waiting.shift());
        credit -= 1;
      }
    };
    const send = (bytes) => {
      for (let at = 0; at < bytes.length; at += MAX_PAYLOAD) {
        waiting.push(packet(T_DATA, STREAM_ID, bytes.subarray(at, at + MAX_PAYLOAD)));
      }
      flush();
    };

    ws.onmessage = ({ data }) => {
      const bytes = new Uint8Array(data);
      const view = new DataView(data);
      const type = bytes[0];
      const id = view.getUint32(1, true);
      if (type === T_CONTINUE) {
        credit = view.getUint32(5, true);
        if (!opened && id === 0) {
          opened = true;
          const name = new TextEncoder().encode(host);
          const head = new Uint8Array(3 + name.length);
          head[0] = STREAM_TCP;
          new DataView(head.buffer).setUint16(1, port, true);
          head.set(name, 3);
          ws.send(packet(T_CONNECT, STREAM_ID, head));
          resolve({ label: `Wisp stream to ${host}:${port} via ${url}`, send, close: () => ws.close() });
        }
        flush();
      } else if (type === T_DATA && id === STREAM_ID) {
        inbox.push(bytes.slice(5));
      } else if (type === T_CLOSE && id === STREAM_ID) {
        if (bytes[5] !== 0x02) log(`wisp: stream closed, reason 0x${bytes[5].toString(16)}`);
        inbox.end();
      }
    };
    ws.onerror = () => reject(new Error(`cannot reach the Wisp server at ${url}`));
    ws.onclose = () => inbox.end();
  });
}
