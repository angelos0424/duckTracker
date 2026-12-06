import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { TrackToolbar } from '../component/TrackToolbar';
import { Task } from '../services/bridgeProtocol';
import { BridgeClient, CACHE_LIMIT } from '../services/BridgeClient';

// Real background listener, BridgeClient and mounted React roots. Only the
// Chrome APIs and paired wire are fixtures; the SQLite/HTTP test is separate.
test('mounted toolbars reconcile removals and resolved imports across worker and socket reconnects', async () => {
  (global as any).IS_REACT_ACT_ENVIRONMENT = true;
  const binding = 'b'.repeat(36),
    id = 'a'.repeat(32);
  const session = {
    bridge: {
      endpoint: 'http://127.0.0.1:8080',
      binding,
      token: 'a'.repeat(64),
    },
  };
  const local = { history: { data: ['watched'] } };
  const sender = {
    id,
    frameId: 0,
    tab: { id: 1 },
    url: 'https://www.youtube.com/',
  };
  let worker: any,
    booting = false,
    clock = 10004;
  const listeners = new Set<any>(),
    storageListeners = new Set<any>();
  const make = (
    urlId: string,
    status: Task['status'],
    attempt: number,
  ): Task => ({ urlId, status, attempt, revision: 1, percent: 0, error: null });
  const rows = new Map<string, Task>();
  for (let i = 0; i < 10000; i++)
    rows.set('cold' + i, make('cold' + i, 'cancelled', i + 1));
  rows.set('watched', make('watched', 'failed', 10001));
  rows.set('other', make('other', 'downloading', 10002));
  rows.set('freshTab', make('freshTab', 'cancelled', 10003));
  const posts: string[] = [];
  global.fetch = jest.fn(async (url: any, opts: any) => {
    const route = String(url).split('/').pop(),
      { urlId, attempt } = JSON.parse(opts.body);
    posts.push(route + ':' + (urlId || ''));
    let result: unknown;
    switch (route) {
      case 'ticket':
        result = { ticket: 'e'.repeat(64) };
        break;
      case 'task':
        result = { throughAttempt: clock, task: rows.get(urlId) ?? null };
        break;
      case 'download':
      case 'retry': {
        if (route === 'retry') expect(attempt).toBe(rows.get(urlId)?.attempt);
        const row = make(urlId, 'pending', ++clock);
        rows.set(urlId, row);
        result = row;
        break;
      }
      default:
        throw Error('unexpected route ' + route);
    }
    return { ok: true, json: async () => result } as Response;
  });
  (global as any).AbortSignal.timeout = jest.fn();
  class Socket {
    static OPEN = 1;
    readyState = 1;
    onmessage: any;
    onclose: any;
    constructor() {
      sockets.push(this);
    }
    frame(m: object) {
      this.onmessage({ data: JSON.stringify(m) });
    }
    close() {
      this.readyState = 3;
      this.onclose?.();
    }
    send(raw: string) {
      const m = JSON.parse(raw);
      if (m.type === 'sync-history') this.frame({ type: 'synced' });
      else if (m.type === 'history-page')
        this.frame({
          type: 'sync-history',
          next: null,
          data:
            rows.get('other')?.status === 'completed'
              ? ['offlineBadge', 'other']
              : [],
        });
      else throw Error('unexpected WS request');
    }
  }
  const sockets: Socket[] = [];
  (global as any).WebSocket = Socket;
  const broadcast = jest.fn(async (_tab, m) => {
    listeners.forEach((fn) => fn(m));
  });
  const dispatch = (m: any) =>
    new Promise<any>((resolve) => worker(m, sender, resolve));
  let holdRead = false,
    delayed: (() => void) | undefined;
  Object.assign(chrome.runtime, {
    id,
    onMessage: {
      addListener: (fn: any) => (booting ? (worker = fn) : listeners.add(fn)),
      removeListener: (fn: any) => listeners.delete(fn),
    },
    sendMessage: async (m: any) => {
      const reply = await dispatch(m);
      if (m.action === 'task_state' && m.text === 'watched' && holdRead) {
        holdRead = false;
        await new Promise<void>((r) => {
          delayed = r;
        });
      }
      return reply;
    },
  });
  Object.assign(chrome.tabs, {
    query: async () => [{ id: 1 }],
    sendMessage: broadcast,
  });
  Object.assign(chrome, {
    storage: {
      session: { get: async () => session },
      local: {
        get: async () => structuredCloneLocal(),
        set: async (v: any) => {
          Object.assign(local, v);
          storageListeners.forEach((fn) =>
            fn({ history: { newValue: v.history } }, 'local'),
          );
        },
      },
      onChanged: {
        addListener: (fn: any) => storageListeners.add(fn),
        removeListener: (fn: any) => storageListeners.delete(fn),
      },
    },
    alarms: { create: jest.fn(), onAlarm: { addListener: jest.fn() } },
  });
  function structuredCloneLocal() {
    return { history: { data: [...local.history.data] } };
  }
  const boot = () => {
    booting = true;
    jest.isolateModules(() => require('../background'));
    booting = false;
  };
  const drain = () =>
    act(async () => {
      await new Promise((r) => setTimeout(r, 0));
    });
  const roots: ReturnType<typeof createRoot>[] = [];
  async function mount(urlId: string) {
    const dom = document.createElement('div');
    document.body.append(dom);
    const root = createRoot(dom);
    roots.push(root);
    await act(async () =>
      root.render(
        <TrackToolbar
          els={{ urlId, url: 'https://youtu.be/' + urlId } as any}
          isPlayList={false}
        />,
      ),
    );
    await drain();
    return dom;
  }
  const status = (el: HTMLElement) =>
    el.querySelector('[role=status]')?.textContent;
  const saved = (el: HTMLElement) =>
    el.querySelector('.save-history-btn')!.classList.contains('saved');
  const click = async (el: HTMLElement) => {
    await act(async () =>
      (el.querySelector('.download-btn') as HTMLButtonElement).click(),
    );
    await drain();
  };
  async function ready(ws: Socket) {
    await act(async () => ws.frame({ type: 'ready' }));
    await drain();
  }
  const removed = (urlId: string) => ({
    type: 'download-removed',
    payload: { urlId, throughAttempt: clock },
  });
  try {
    boot();
    await drain();
    await ready(sockets[0]);
    const watched = await mount('watched'),
      other = await mount('other');
    expect(status(watched)).toBe('failed');
    expect(status(other)).toBe('downloading');
    expect(saved(other)).toBe(false);
    expect(saved(watched)).toBe(true);
    // A point read completed before the delete but its reply to this tab is delayed.
    holdRead = true;
    await act(async () => {
      listeners.forEach((fn) =>
        fn({ action: 'refresh_tasks', text: { binding } }),
      );
    });
    await drain();
    expect(delayed).toBeDefined();
    rows.delete('watched');
    await act(async () => sockets[0].frame(removed('watched')));
    await drain();
    await act(async () => delayed!());
    await drain();
    expect(status(watched)).toBe('');
    expect(saved(watched)).toBe(true);
    expect(
      (
        await dispatch({
          action: 'retry',
          text: { urlId: 'watched', attempt: 10001, binding },
        })
      ).ok,
    ).toBe(false);
    expect(posts).not.toContain('retry:watched');
    await click(watched);
    expect(status(watched)).toBe('pending');
    expect(posts).toContain('download:watched');
    const replaced = rows.get('watched')!;
    await act(async () =>
      sockets[0].frame({
        type: 'download-removed',
        payload: { urlId: 'watched', throughAttempt: replaced.attempt - 1 },
      }),
    );
    await drain();
    expect(status(watched)).toBe('pending');
    // Ordinary same-binding reconnect misses a failure and a completion.
    sockets[0].close();
    rows.set('watched', { ...replaced, revision: 2, status: 'cancelled' });
    rows.set('other', {
      ...rows.get('other')!,
      revision: 2,
      status: 'completed',
      percent: 100,
    });
    await act(async () => {
      await new Promise((r) => setTimeout(r, 1100));
    });
    expect(sockets.length).toBe(2);
    posts.length = 0;
    broadcast.mockClear();
    await ready(sockets[1]);
    expect(posts.sort()).toEqual(['task:other', 'task:watched']);
    expect(broadcast.mock.calls.map((c) => c[1].action)).toEqual([
      'refresh_tasks',
    ]);
    expect(status(watched)).toBe('cancelled');
    expect(status(other)).toBe('completed');
    expect(saved(other)).toBe(true);
    expect(local.history.data).toContain('offlineBadge');
    // Same-binding lookup and a newer WS revision cross on delivery.
    delayed = undefined;
    holdRead = true;
    await act(async () => {
      listeners.forEach((fn) =>
        fn({ action: 'refresh_tasks', text: { binding } }),
      );
    });
    await drain();
    expect(delayed).toBeDefined();
    const latest = {
      ...replaced,
      attempt: ++clock,
      revision: 1,
      status: 'queued' as const,
    };
    rows.set('watched', latest);
    await act(async () =>
      sockets[1].frame({ type: 'download-status', payload: latest }),
    );
    await drain();
    await act(async () => delayed!());
    await drain();
    expect(status(watched)).toBe('queued');
    // A newer committed failure may be deleted before this tab gets a frame.
    const failedAgain = { ...latest, revision: 2, status: 'failed' as const };
    rows.set('watched', failedAgain);
    await act(async () =>
      sockets[1].frame({ type: 'download-status', payload: failedAgain }),
    );
    await drain();
    expect(status(watched)).toBe('failed');
    // Lose the whole worker and its cache. No delete frame, same content roots and binding.
    sockets[1].readyState = 3;
    rows.delete('watched');
    boot();
    await drain();
    posts.length = 0;
    broadcast.mockClear();
    await ready(sockets[2]);
    expect(posts.sort()).toEqual(['task:other', 'task:watched']);
    expect(broadcast).toHaveBeenCalledTimes(1);
    expect(status(watched)).toBe('');
    expect(saved(watched)).toBe(true);
    await click(watched);
    expect(posts).toContain('download:watched');
    const fresh = await mount('freshTab');
    expect(status(fresh)).toBe('cancelled');
    expect(saved(fresh)).toBe(false);
    await click(fresh);
    expect(posts).toContain('retry:freshTab');
    expect(status(fresh)).toBe('pending');

    const liveImport = await mount('liveImport');
    const offlineImport = await mount('offlineImport');
    expect(status(liveImport)).toBe('');
    expect(status(offlineImport)).toBe('');
    expect(posts).toEqual(
      expect.arrayContaining(['task:liveImport', 'task:offlineImport'])
    );

    // Both caches have observed absence. A legacy attempt of 1 is stale.
    const stale = make('liveImport', 'cancelled', 1);
    broadcast.mockClear();
    await act(async () =>
      sockets[2].frame({ type: 'download-status', payload: stale })
    );
    await drain();
    expect(broadcast).not.toHaveBeenCalled();
    expect(status(liveImport)).toBe('');

    const resolved = make('liveImport', 'cancelled', ++clock);
    rows.set('liveImport', resolved);
    await act(async () =>
      sockets[2].frame({ type: 'download-status', payload: resolved })
    );
    await drain();
    expect(broadcast).toHaveBeenCalledWith(1, {
      action: 'download_status',
      text: { task: resolved, binding },
    });
    expect(status(liveImport)).toBe('cancelled');

    // This second resolution misses the socket. The mounted tab still knows
    // the absent clock, so its reconnect lookup must advance past it.
    sockets[2].close();
    rows.set('offlineImport', make('offlineImport', 'cancelled', ++clock));
    await act(async () => {
      await new Promise((r) => setTimeout(r, 1100));
    });
    await ready(sockets[3]);
    expect(status(liveImport)).toBe('cancelled');
    expect(status(offlineImport)).toBe('cancelled');
    for (const key of ['liveImport', 'offlineImport']) {
      expect(posts).not.toContain('download:' + key);
      expect(posts).not.toContain('retry:' + key);
    }
    await click(offlineImport);
    expect(posts).toContain('retry:offlineImport');
    expect(status(offlineImport)).toBe('pending');
  } finally {
    await act(async () => roots.forEach((r) => r.unmount()));
    document.body.replaceChildren();
  }
});

test('live receipt cache is bounded even without navigation or reconnect', async () => {
  const c = new BridgeClient(
    async () => [],
    jest.fn(),
    jest.fn(),
    jest.fn(),
    jest.fn(),
  );
  for (let i = 0; i < 10000; i++)
    await c.accept(
      {
        urlId: 'job' + i,
        attempt: i + 1,
        revision: 1,
        status: 'cancelled',
        percent: 0,
        error: null,
      },
      'binding',
    );
  expect(
    Array.from({ length: 10000 }, (_, i) => c.get('job' + i, 'binding')).filter(
      Boolean,
    ),
  ).toHaveLength(CACHE_LIMIT);
});
