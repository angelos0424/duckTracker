import {
  request,
  session,
  Session,
  validSecret,
  BridgeHttpError,
} from './ApiService';
import { Task, task, newer, validId } from './bridgeProtocol';

// One worker owns the socket and ordered local side effects. Close/reconfigure
// invalidates outstanding async reads before their results can be applied.
export class BridgeClient {
  private epoch = 0;
  private socket?: WebSocket;
  private timer?: ReturnType<typeof setTimeout>;
  private retryDelay = 1000;
  private latest = new Map<string, { task: Task; binding: string }>();
  private tail: Promise<unknown> = Promise.resolve();
  constructor(
    private history: () => Promise<string[]>,
    private merge: (ids: string[]) => Promise<void>,
    private publish: (t: Task, binding: string) => Promise<void>,
  ) {}
  ordered<T>(op: () => Promise<T>): Promise<T> {
    const p = this.tail.then(op);
    this.tail = p.catch(() => {});
    return p;
  }
  async reload() {
    const g = ++this.epoch;
    clearTimeout(this.timer);
    this.socket?.close();
    this.socket = undefined;
    this.latest.clear();
    const s = await session();
    if (g !== this.epoch || !s) return;
    this.retryDelay = 1000;
    await this.connect(g, s);
  }
  async call(path: string, data?: unknown, expectedBinding?: string) {
    const s = await session();
    if (!s || (expectedBinding !== undefined && expectedBinding !== s.binding))
      throw Error('Pairing changed or missing');
    const result = await request(s.endpoint, path, data, s.token);
    const now = await session();
    if (now?.token !== s.token || now.endpoint !== s.endpoint)
      throw Error('Pairing changed');
    return { result, binding: s.binding };
  }
  async accept(t: unknown, binding: string) {
    if (!task(t)) throw Error('Invalid task receipt');
    const old = this.latest.get(t.urlId);
    if (old?.binding === binding && !newer(t, old.task)) return;
    const epoch = this.epoch;
    if (t.status === 'completed') await this.merge([t.urlId]);
    if (epoch !== this.epoch) return;
    this.latest.set(t.urlId, { task: t, binding });
    await this.publish(t, binding);
  }
  get(id: string, binding?: string) {
    const entry = this.latest.get(id);
    return entry && entry.binding === binding ? entry.task : undefined;
  }
  private async connect(g: number, s: Session) {
    const retry = () => {
      if (g !== this.epoch) return;
      this.timer = setTimeout(() => void this.connect(g, s), this.retryDelay);
      this.retryDelay = Math.min(30000, this.retryDelay * 2);
    };
    try {
      const { ticket } = await request(s.endpoint, 'ticket', {}, s.token);
      if (g !== this.epoch) return;
      if (!validSecret(ticket)) throw Error();
      const ws = new WebSocket(s.endpoint.replace('http:', 'ws:') + '/events', [
        'ducktracker.v1',
        `ticket.${ticket}`,
      ]);
      this.socket = ws;
      const current = () =>
        g === this.epoch &&
        this.socket === ws &&
        ws.readyState === WebSocket.OPEN;
      let phase: 'ready' | 'ack' | 'page' | 'idle' = 'ready';
      let ids: string[] = [],
        offset = 0,
        cursor: string | null = null;
      const send = (obj: object) => {
        if (current()) ws.send(JSON.stringify(obj));
      };
      const next = () => {
        if (offset < ids.length) {
          phase = 'ack';
          send({
            type: 'sync-history',
            data: { data: ids.slice(offset, offset + 128) },
          });
          offset += 128;
        } else {
          phase = 'page';
          send({ type: 'history-page', after: cursor });
        }
      };
      ws.onmessage = (event) => {
        void this.ordered(async () => {
          if (!current()) return;
          if (typeof event.data !== 'string' || event.data.length > 32768)
            throw Error();
          const m = JSON.parse(event.data);
          if (m.type === 'ready' && phase === 'ready') {
            const tasks = await request(s.endpoint, 'downloads', {}, s.token);
            if (!Array.isArray(tasks)) throw Error();
            for (const t of tasks) {
              if (!current()) return;
              await this.accept(t, s.binding);
            }
            ids = [...new Set((await this.history()).filter(validId))];
            next();
          } else if (m.type === 'download-status' && phase !== 'ready') {
            await this.accept(m.payload, s.binding);
          } else if (m.type === 'synced' && phase === 'ack') {
            next();
          } else if (m.type === 'sync-history' && phase === 'page') {
            const page = m.data;
            if (
              !Array.isArray(page) ||
              page.length > 128 ||
              !page.every(
                (id, i) =>
                  validId(id) &&
                  (i ? id > page[i - 1] : !cursor || id > cursor),
              ) ||
              !(
                m.next === null ||
                (page.length === 128 && m.next === page[127])
              )
            )
              throw Error();
            if (page.length) await this.merge(page);
            cursor = m.next;
            if (cursor) next();
            else {
              phase = 'idle';
              this.retryDelay = 1000;
            }
          } else throw Error();
        }).catch(() => ws.close());
      };
      ws.onerror = () => ws.close();
      ws.onclose = () => {
        if (this.socket === ws) {
          this.socket = undefined;
          retry();
        }
      };
    } catch (e) {
      // A revoked or replaced credential cannot recover by retrying. Stop waking
      // the worker; a fresh explicit pairing starts a new generation.
      if (
        e instanceof BridgeHttpError &&
        e.status === 401 &&
        g === this.epoch
      ) {
        if ((await session())?.token === s.token)
          await chrome.storage.session.remove('bridge');
        return;
      }
      retry();
    }
  }
}
