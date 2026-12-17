// Mock Gmail API + Microsoft Graph serving the adapter test fixtures, for browser walks without real accounts:
//   bun crates/rustbird-web/mock-rest.ts   then open /gui/?rest_base=http://127.0.0.1:8463
// The second Gmail history call and the second Graph inbox delta return the incremental fixtures.
const port = Number(process.env.PORT ?? 8463);
const dir = new URL('../rustbird-proto/tests/fixtures/rest/', import.meta.url).pathname;
const origin = `http://127.0.0.1:${port}`;
const cors = {
  'access-control-allow-origin': '*',
  'access-control-allow-methods': 'GET, POST, PATCH, DELETE, OPTIONS',
  'access-control-allow-headers': 'authorization, content-type, prefer',
  'cross-origin-resource-policy': 'cross-origin',
};
let gmailHistoryCalls = 0;

async function fixture(path: string, status = 200) {
  const file = Bun.file(dir + path);
  if (!(await file.exists())) return new Response('{"error":{"code":404,"message":"not found"}}', { status: 404, headers: cors });
  const text = (await file.text()).replaceAll('https://graph.microsoft.com', origin);
  const type = path.endsWith('.eml') ? 'message/rfc822' : 'application/json';
  return new Response(text, { status, headers: { ...cors, 'content-type': type } });
}
const empty = (status: number, body = '{}') => new Response(status === 204 || status === 202 ? null : body, { status, headers: cors });

function gmail(method: string, path: string, q: URLSearchParams) {
  if (path === 'labels') return fixture('gmail/labels.json');
  if (path === 'profile') return fixture('gmail/profile.json');
  if (path === 'history') return fixture(gmailHistoryCalls++ === 0 ? 'gmail/history.json' : 'gmail/history_empty.json');
  if (path === 'messages' && method === 'GET') {
    const lists: Record<string, string> = { INBOX: 'list_inbox', SENT: 'list_sent', Label_7: 'list_label7' };
    return fixture(`gmail/${lists[q.get('labelIds') ?? ''] ?? 'list_empty'}.json`);
  }
  if (path === 'messages/send') return fixture('gmail/send.json');
  const m = path.match(/^messages\/([^/]+)(\/(modify|trash))?$/);
  if (m && method === 'GET') return fixture(`gmail/message_${m[1]}.json`);
  if (m?.[3] === 'modify') return fixture('gmail/modify.json');
  if (m?.[3] === 'trash') return empty(200);
}

function graph(method: string, path: string, q: URLSearchParams) {
  if (path === '') return fixture('graph/me.json');
  if (path === 'mailFolders/delta') return fixture(q.get('$skiptoken') ? 'graph/folders_delta_2.json' : 'graph/folders_delta_1.json');
  const delta = path.match(/^mailFolders\/([^/]+)\/messages\/delta$/);
  if (delta) {
    const inbox = delta[1].endsWith('inbox');
    if (q.get('$deltatoken') === 'INBOXD1') return fixture('graph/messages_delta_inbox_incr.json');
    if (inbox && q.get('$skiptoken') === 'INBOX2') return fixture('graph/messages_delta_inbox_2.json');
    if (inbox && !q.get('$deltatoken')) return fixture('graph/messages_delta_inbox_1.json');
    if (delta[1].endsWith('sent') && !q.get('$deltatoken')) return fixture('graph/messages_delta_sent.json');
    return fixture('graph/messages_delta_empty.json');
  }
  const wk = path.match(/^mailFolders\/([a-z]+)$/);
  if (wk) return fixture(`graph/wellknown_${wk[1]}.json`);
  const value = path.match(/^messages\/([^/]+)\/\$value$/);
  if (value) return fixture(`graph/message_${value[1]}.eml`);
  if (path === 'sendMail') return empty(202);
  if (path === 'messages' && method === 'POST') return fixture('graph/create_message.json', 201);
  if (/^messages\/[^/]+\/(move|send)$/.test(path)) return empty(path.endsWith('send') ? 202 : 201);
  if (/^messages\/[^/]+$/.test(path)) return empty(method === 'DELETE' ? 204 : 200);
}

Bun.serve({
  hostname: '127.0.0.1',
  port,
  async fetch(req) {
    const url = new URL(req.url);
    if (req.method === 'OPTIONS') return empty(204);
    const path = decodeURIComponent(url.pathname);
    console.log(`${req.method} ${path}${url.search} ${req.headers.get('authorization') ?? ''}`);
    const g = path.match(/^\/gmail\/v1\/users\/me\/?(.*)$/);
    const m = path.match(/^\/v1\.0\/me\/?(.*)$/);
    const res = g ? await gmail(req.method, g[1], url.searchParams) : m ? await graph(req.method, m[1], url.searchParams) : undefined;
    return res ?? new Response('{"error":{"code":"NotFound","message":"no mock route"}}', { status: 404, headers: cors });
  },
});
console.log(`mock Gmail API + Graph on ${origin}`);
