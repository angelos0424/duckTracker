const id = 'abcdefghijklmnopabcdefghijklmnop';
const sender = {
  id,
  frameId: 0,
  tab: { id: 1 },
  url: 'https://www.youtube.com/watch?v=vid',
};
const popup = { id, url: `chrome-extension://${id}/popup.html` };
let local: any, active: any;
let message: any,
  updated: any,
  wsCount = 0;
beforeEach(() => {
  jest.resetModules();
  local = { history: { data: [] } };
  active = {};
  wsCount = 0;
  Object.assign(chrome.runtime, { id });
  (chrome.tabs.query as jest.Mock).mockResolvedValue([{ id: 1 }]);
  (chrome.tabs.sendMessage as jest.Mock).mockResolvedValue(undefined);
  Object.assign(chrome, {
    storage: {
      local: {
        get: async () => local,
        set: async (v: any) => Object.assign(local, v),
      },
      session: { get: async () => active },
      onChanged: { addListener: jest.fn() },
    },
    alarms: {
      onAlarm: { addListener: jest.fn() },
      clear: jest.fn(),
      create: jest.fn(),
    },
  });
  (chrome.runtime.onMessage.addListener as jest.Mock).mockImplementation(
    (fn) => (message = fn),
  );
  (chrome.tabs.onUpdated.addListener as jest.Mock).mockImplementation(
    (fn) => (updated = fn),
  );
  global.fetch = jest.fn();
  (global as any).WebSocket = class {
    constructor() {
      wsCount++;
    }
  };
  require('../background');
});
afterEach(() => {
  jest.clearAllMocks();
});
const dispatch = (action: string, text: any, from: any = sender) =>
  new Promise<any>((resolve) => {
    if (message({ action, text }, from, resolve) !== true) resolve(undefined);
  });
test('local check, explicit mark/unmark, and popup-only restore/clear', async () => {
  expect(await dispatch('check', 'vid')).toEqual({ success: false });
  expect(await dispatch('save_history', { urlId: 'vid' })).toEqual({
    success: true,
  });
  expect(await dispatch('check', 'vid')).toEqual({ success: true });
  expect(await dispatch('save_history', { urlId: 'vid' })).toEqual({
    success: false,
  });
  expect(await dispatch('restore_history', ['a', 'a'], popup)).toEqual({
    ok: true,
  });
  expect(local.history.data).toEqual(['a']);
  expect(await dispatch('clear_history', null)).toBeUndefined();
  expect(await dispatch('clear_history', null, popup)).toEqual({ ok: true });
  expect(local.history.data).toEqual([]);
  expect(fetch).not.toHaveBeenCalled();
});
test('unpaired and unauthorized messages never fetch or open WS', async () => {
  expect((await dispatch('download', { urlId: 'vid' })).ok).toBe(false);
  for (const from of [
    { ...sender, frameId: 1 },
    { ...sender, url: 'https://example.net/' },
    { ...sender, id: 'other' },
    popup,
  ])
    expect(await dispatch('download', { urlId: 'vid' }, from)).toBeUndefined();
  expect(wsCount).toBe(0);
  expect(fetch).not.toHaveBeenCalled();
});
test('navigation only notifies the actual supported tab', () => {
  updated(1, { status: 'complete' }, sender);
  updated(7, { status: 'complete' }, { url: 'https://example.net/' });
  expect(chrome.tabs.sendMessage).toHaveBeenCalledTimes(1);
  expect(chrome.tabs.sendMessage).toHaveBeenCalledWith(
    1,
    expect.objectContaining({ action: 'url_changed' }),
  );
});
test('worker sends only typed start fields and parses one response; no early check', async () => {
  active = {
    bridge: {
      endpoint: 'http://127.0.0.1:9361',
      token: 'e'.repeat(64),
      binding: 'b'.repeat(36),
    },
  };
  const task = {
    urlId: 'vid',
    attempt: 1,
    revision: 1,
    status: 'pending',
    percent: 0,
    error: null,
  };
  const json = jest.fn().mockResolvedValue(task);
  (fetch as jest.Mock).mockResolvedValue({ ok: true, json });
  (global as any).AbortSignal.timeout = jest.fn();
  const url = sender.url;
  expect(
    await dispatch('download', { urlId: 'vid', url, ignored: 'ignored' }),
  ).toEqual({ ok: true, task, binding: active.bridge.binding });
  expect(json).toHaveBeenCalledTimes(1);
  expect(fetch).toHaveBeenCalledWith(
    active.bridge.endpoint + '/download',
    expect.objectContaining({
      body: JSON.stringify({ urlId: 'vid', url }),
      redirect: 'error',
    }),
  );
  expect(local.history.data).toEqual([]);
});

test('old desktop binding cannot stop an attempt on a new pairing', async () => {
  active = {
    bridge: {
      endpoint: 'http://127.0.0.1',
      token: 'a'.repeat(64),
      binding: 'b'.repeat(36),
    },
  };
  expect(
    (
      await dispatch('stop_download', {
        urlId: 'vid',
        attempt: 1,
        binding: 'z'.repeat(36),
      })
    ).ok,
  ).toBe(false);
  expect(fetch).not.toHaveBeenCalled();
});
