// OAuth for the Gmail API and Microsoft Graph in the browser build; tokens stay in this page's memory.
(() => {
  const GOOGLE_AUTH = 'https://accounts.google.com/o/oauth2/v2/auth';
  const GOOGLE_SCOPE = 'https://www.googleapis.com/auth/gmail.modify';
  const MS_AUTH = 'https://login.microsoftonline.com/consumers/oauth2/v2.0';
  const MS_SCOPE = 'openid offline_access User.Read Mail.ReadWrite Mail.Send';
  const REDIRECT = `${location.origin}/gui/oauth-callback.html`;

  // Debug: `?rest_base=http://127.0.0.1:PORT` points both APIs at a local mock and signs in with a fake token.
  const mock = new URLSearchParams(location.search).get('rest_base');
  const restBase = mock && /^http:\/\/(127\.0\.0\.1|localhost)(:\d+)?$/.test(mock) ? mock : null;

  const tokens = new Map();
  let last = null;
  const key = (provider, clientId, email) => `${provider} ${clientId} ${email.toLowerCase()}`;
  const b64url = (bytes) => btoa(String.fromCharCode(...bytes)).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
  const random = (n) => b64url(crypto.getRandomValues(new Uint8Array(n)));

  // The popup returns through oauth-callback.html on a BroadcastChannel (COOP severs window.opener).
  function popup(url, state) {
    return new Promise((resolve, reject) => {
      const ch = new BroadcastChannel('rustbird-oauth');
      const timer = setTimeout(() => (ch.close(), reject(new Error('sign-in timed out'))), 5 * 60_000);
      ch.onmessage = (e) => {
        if (e.data?.state !== state) return;
        clearTimeout(timer);
        ch.close();
        const p = new URLSearchParams(e.data.params);
        if (p.has('error')) reject(new Error(p.get('error_description') || p.get('error')));
        else resolve(p);
      };
      if (!window.open(url, 'rustbird-oauth', 'popup,width=520,height=680')) {
        clearTimeout(timer);
        ch.close();
        reject(new Error('the sign-in popup was blocked'));
      }
    });
  }

  async function google(clientId, hint) {
    const state = random(16);
    const q = new URLSearchParams({ client_id: clientId, redirect_uri: REDIRECT, response_type: 'token', scope: GOOGLE_SCOPE, include_granted_scopes: 'true', state });
    if (hint) q.set('login_hint', hint);
    else q.set('prompt', 'select_account');
    const p = await popup(`${GOOGLE_AUTH}?${q}`, state);
    if (!p.get('access_token')) throw new Error('the sign-in returned no access token');
    return { token: p.get('access_token'), exp: Date.now() + Number(p.get('expires_in') || 3600) * 1000 };
  }

  async function msToken(clientId, params) {
    const res = await fetch(`${MS_AUTH}/token`, { method: 'POST', body: new URLSearchParams({ client_id: clientId, scope: MS_SCOPE, ...params }) });
    const body = await res.json();
    if (!res.ok) throw new Error(body.error_description || body.error || `HTTP ${res.status}`);
    return { token: body.access_token, exp: Date.now() + Number(body.expires_in || 3600) * 1000, refresh: body.refresh_token };
  }

  async function microsoft(clientId, hint) {
    const verifier = random(32);
    const challenge = b64url(new Uint8Array(await crypto.subtle.digest('SHA-256', new TextEncoder().encode(verifier))));
    const state = random(16);
    const q = new URLSearchParams({ client_id: clientId, response_type: 'code', response_mode: 'query', redirect_uri: REDIRECT, scope: MS_SCOPE, code_challenge: challenge, code_challenge_method: 'S256', state });
    if (hint) q.set('login_hint', hint);
    else q.set('prompt', 'select_account');
    const p = await popup(`${MS_AUTH}/authorize?${q}`, state);
    if (!p.get('code')) throw new Error('the sign-in returned no authorization code');
    return msToken(clientId, { grant_type: 'authorization_code', code: p.get('code'), redirect_uri: REDIRECT, code_verifier: verifier });
  }

  window.rustbirdOAuth = {
    base: (provider) => restBase ?? undefined,

    async signIn(provider, clientId, hint) {
      const rec = restBase
        ? { token: `mock-${provider}`, exp: Date.now() + 3600_000 }
        : provider === 'gmail' ? await google(clientId, hint) : await microsoft(clientId, hint);
      last = { provider, clientId, rec };
      return rec.token;
    },

    adopt(provider, clientId, email) {
      if (last?.provider === provider && last.clientId === clientId) tokens.set(key(provider, clientId, email), last.rec);
      last = null;
    },

    async token(provider, clientId, email) {
      const rec = tokens.get(key(provider, clientId, email));
      if (!rec) throw new Error('not signed in in this tab');
      if (rec.exp > Date.now() + 60_000) return rec.token;
      if (!rec.refresh) throw new Error('the access token expired');
      // One refresh per account; concurrent callers share it.
      rec.pending ??= msToken(clientId, { grant_type: 'refresh_token', refresh_token: rec.refresh })
        .then((next) => Object.assign(rec, { token: next.token, exp: next.exp, refresh: next.refresh ?? rec.refresh }))
        .finally(() => { rec.pending = null; });
      return (await rec.pending).token;
    },
  };
})();
