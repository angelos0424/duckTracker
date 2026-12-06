// Imported only by trusted extension pages / the MV3 worker. Never put a secret in
// a content-script message, synced storage, a URL, a thrown error, or a log.
export type Session = { endpoint: string; token: string; binding: string };
export const validSecret = (s: unknown): s is string =>
  typeof s === 'string' && /^[a-f0-9]{64}$/.test(s);
export function endpoint(value: unknown): string {
  if (
    typeof value !== 'string' ||
    !/^http:\/\/127\.0\.0\.1(?::[1-9][0-9]{0,4})?\/?$/.test(value)
  )
    throw Error('Use http://127.0.0.1:PORT');
  return new URL(value).origin;
}
export async function session(): Promise<Session | undefined> {
  const { bridge } = await chrome.storage.session.get('bridge');
  if (
    bridge &&
    validSecret(bridge.token) &&
    typeof bridge.binding === 'string' &&
    bridge.binding.length === 36
  )
    return {
      endpoint: endpoint(bridge.endpoint),
      token: bridge.token,
      binding: bridge.binding,
    };
}
export class BridgeHttpError extends Error {
  constructor(readonly status: number) {
    super(`Bridge returned ${status}`);
  }
}
export async function request(
  base: string,
  path: string,
  data?: unknown,
  token?: string,
) {
  const headers: Record<string, string> = {
    'X-DuckTracker-Client': `chrome-extension://${chrome.runtime.id}`,
  };
  if (token) headers.Authorization = `Bearer ${token}`;
  if (data !== undefined) headers['Content-Type'] = 'application/json';
  const r = await fetch(`${endpoint(base)}/${path}`, {
    method: data === undefined ? 'GET' : 'POST',
    headers,
    body: JSON.stringify(data),
    redirect: 'error',
    credentials: 'omit',
    cache: 'no-store',
    signal: AbortSignal.timeout(5000),
  });
  if (!r.ok) throw new BridgeHttpError(r.status);
  return r.json();
}
export async function pair(base: string, code: string) {
  base = endpoint(base);
  if (!validSecret(code))
    throw Error('Enter the code displayed by the desktop');
  const previous = await session();
  if (previous && previous.endpoint !== base)
    throw Error('Disconnect the previous endpoint first');
  const { token } = await request(base, 'pair', { code });
  if (!validSecret(token)) throw Error('Invalid pairing response');
  await chrome.storage.session.setAccessLevel({
    accessLevel: 'TRUSTED_CONTEXTS',
  });
  await chrome.storage.session.set({
    bridge: { endpoint: base, token, binding: crypto.randomUUID() },
  });
}
export async function unpair() {
  const s = await session();
  try {
    if (s) await request(s.endpoint, 'unpair', {}, s.token);
  } finally {
    await chrome.storage.session.remove('bridge');
  }
}
