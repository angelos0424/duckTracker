import {
  request,
  session,
  Session,
  validSecret,
  BridgeHttpError,
} from './ApiService';
import {
  State,
  Task,
  task,
  advances,
  validClock,
  validId,
} from './bridgeProtocol';

// One worker owns the socket and ordered local side effects. Close/reconfigure
// invalidates outstanding async reads before their results can be applied.
export const CACHE_LIMIT = 64;
export class BridgeClient {
  private epoch = 0;
  private socket?: WebSocket;
  private timer?: ReturnType<typeof setTimeout>;
  private retryDelay = 1000;
  private latest = new Map<string, { state: State; binding: string }>();
  private tail: Promise<unknown> = Promise.resolve();
  constructor(
    private history: () => Promise<string[]>,
    private merge: (ids: string[]) => Promise<void>,
    private publish: (t: Task, binding: string) => Promise<void>,
    private removed: (
      id: string,
      through: number,
      binding: string,
    ) => Promise<void>,
    private refresh: (binding: string) => Promise<void>,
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
  private remember(id: string, state: State, binding: string) {
    this.latest.delete(id);
    this.latest.set(id, { state, binding });
    if (this.latest.size > CACHE_LIMIT)
      this.latest.delete(this.latest.keys().next().value!);
  }
  private state(id: string, binding: string) {
    const entry = this.latest.get(id);
    return entry?.binding === binding ? entry.state : undefined;
  }
  async lookup(id: string, binding: string): Promise<State> {
    const { result } = await this.call('task', { urlId: id }, binding);
    if (!validClock(result?.throughAttempt)) throw Error('Invalid task lookup');
    if (result.task === null) {
      const missing = { task: null, throughAttempt: result.throughAttempt };
      if (advances(missing, this.state(id, binding)))
        this.remember(id, missing, binding);
      return missing;
    }
    if (
      !task(result.task) ||
      result.task.urlId !== id ||
      result.task.attempt > result.throughAttempt
    )
      throw Error('Invalid task lookup');
    return { task: result.task };
  }
  async accept(t: unknown, binding: string) {
    if (!task(t)) throw Error('Invalid task receipt');
    if (!advances({ task: t }, this.state(t.urlId, binding))) return;
    const epoch = this.epoch;
    if (t.status === 'completed') await this.merge([t.urlId]);
    if (epoch !== this.epoch) return;
    this.remember(t.urlId, { task: t }, binding);
    await this.publish(t, binding);
  }
  get(id: string, binding: string) {
    return this.state(id, binding)?.task ?? undefined;
  }
  obsolete(id: string, attempt: number, binding: string) {
    const s = this.state(id, binding);
    return s && !s.task && attempt <= s.throughAttempt;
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
      // Do not turn a live burst during HTTP/Chrome storage I/O into an
      // unbounded queue of event closures. Reconnect and re-read on overflow.
      let pendingFrames = 0;
      ws.onmessage = (event) => {
        if (!current()) return;
        if (pendingFrames >= 128) {
          ws.close();
          return;
        }
        pendingFrames++;
        void this.ordered(async () => {
          if (!current()) return;
          if (typeof event.data !== 'string' || event.data.length > 32768)
            throw Error();
          const m = JSON.parse(event.data);
          if (m.type === 'ready' && phase === 'ready') {
            // One invalidation per tab, not one status broadcast per DB row.
            // Mounted toolbars ask for their own ID, including after worker loss.
            await this.refresh(s.binding);
            if (!current()) return;
            ids = [...new Set((await this.history()).filter(validId))];
            next();
          } else if (m.type === 'download-status' && phase !== 'ready') {
            await this.accept(m.payload, s.binding);
          } else if (m.type === 'download-removed' && phase !== 'ready') {
            const { urlId, throughAttempt } = m.payload;
            if (!validId(urlId) || !validClock(throughAttempt)) throw Error();
            const missing = { task: null, throughAttempt };
            if (advances(missing, this.state(urlId, s.binding))) {
              this.remember(urlId, missing, s.binding);
            }
            // A point read by one tab may have already cached this tombstone;
            // other mounted tabs still need the committed removal.
            await this.removed(urlId, throughAttempt, s.binding);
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
        })
          .catch(() => ws.close())
          .finally(() => {
            pendingFrames--;
          });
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
