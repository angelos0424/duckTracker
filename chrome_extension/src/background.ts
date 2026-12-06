import { BridgeClient } from './services/BridgeClient';
import { session } from './services/ApiService';
import { Task, validId } from './services/bridgeProtocol';
import { getItem, setItems, deleteItem } from './storage';

const origin = `chrome-extension://${chrome.runtime.id}`;
const youtube = (url?: string) =>
  !!url && url.startsWith('https://www.youtube.com/');
async function broadcast(action: string, text?: unknown) {
  const tabs = await chrome.tabs.query({ url: 'https://www.youtube.com/*' });
  await Promise.all(
    tabs
      .filter((t) => t.id !== undefined)
      .map((t) =>
        chrome.tabs.sendMessage(t.id!, { action, text }).catch(() => {}),
      ),
  );
}
const merge = async (ids: string[]) => {
  if (!(await setItems(ids)).success) throw Error('Local history unavailable');
};
const client = new BridgeClient(
  async () => (await getItem()).data,
  merge,
  (t: Task, binding: string) =>
    broadcast('download_status', { task: t, binding }),
  (urlId, throughAttempt, binding) =>
    broadcast('download_removed', { urlId, throughAttempt, binding }),
  (binding) => broadcast('refresh_tasks', { binding }),
);
chrome.storage.onChanged.addListener((changes, area) => {
  if (area === 'session' && changes.bridge) {
    const binding = changes.bridge.newValue?.binding;
    // Order the reset before the replacement socket's ready/refresh, and after
    // any already-started delivery from the retired binding.
    void client.ordered(() =>
      broadcast('bridge_changed', {
        binding: typeof binding === 'string' ? binding : null,
      }),
    );
    void client.reload();
    void setup();
  }
});
chrome.tabs.onUpdated.addListener((id, change, t) => {
  if (change.status === 'complete' && youtube(t.url))
    void chrome.tabs
      .sendMessage(id, { action: 'url_changed', text: { url: t.url } })
      .catch(() => {});
});
// MV3 may suspend and discard timers. Startup always reloads session credentials;
// the alarm wakes a suspended worker without resetting a healthy socket.
chrome.alarms.onAlarm.addListener(() => {});
async function setup() {
  if (await session())
    await chrome.alarms.create('bridge-wake', { periodInMinutes: 1 });
  else await chrome.alarms.clear('bridge-wake');
}
void setup();
void client.reload();

chrome.runtime.onMessage.addListener((m, sender, reply) => {
  if (sender.id !== chrome.runtime.id || !m || typeof m.action !== 'string')
    return;
  const popup = sender.url === origin + '/popup.html';
  if (
    popup &&
    (m.action === 'toggle_toolbar_visibility' ||
      m.action === 'recreate_toolbars')
  ) {
    void broadcast(
      m.action === 'recreate_toolbars' ? 'remove_toolbar' : m.action,
    ).then(
      () => reply({ ok: true }),
      () => reply({ ok: false }),
    );
    return true;
  }
  if (
    popup &&
    (m.action === 'clear_history' || m.action === 'restore_history')
  ) {
    void client
      .ordered(async () => {
        const data = m.action === 'clear_history' ? [] : m.text;
        if (!Array.isArray(data) || !data.every(validId)) throw Error();
        await chrome.storage.local.set({
          history: { data: [...new Set(data)] },
        });
      })
      .then(
        () => reply({ ok: true }),
        () => reply({ ok: false }),
      );
    return true;
  }
  if (!sender.tab || sender.frameId !== 0 || !youtube(sender.url)) return;
  const id =
    m.action === 'check' || m.action === 'task_state' ? m.text : m.text?.urlId;
  if (!validId(id)) return;
  void client
    .ordered(async () => {
      if (m.action === 'check' || m.action === 'task_state') {
        const badge =
          m.action === 'check'
            ? { success: (await getItem()).data.includes(id) }
            : {};
        const binding = (await session())?.binding;
        if (!binding) return badge;
        try {
          return { ...badge, binding, ...(await client.lookup(id, binding)) };
        } catch {
          // Disconnection isn't a deletion. The next ready refreshes visible IDs.
          return badge;
        }
      }
      if (m.action === 'save_history') {
        const marked = !(await getItem()).data.includes(id);
        if (await session())
          await client.call('save_history', { urlId: id, marked });
        if (marked) await merge([id]);
        else if (!(await deleteItem(id))) throw Error();
        return { success: marked };
      }
      let t;
      if (m.action === 'download')
        t = await client.call('download', { urlId: id, url: m.text.url });
      else if (
        (m.action === 'stop_download' || m.action === 'retry') &&
        typeof m.text.binding === 'string' &&
        Number.isSafeInteger(m.text.attempt) &&
        m.text.attempt > 0 &&
        !client.obsolete(id, m.text.attempt, m.text.binding)
      )
        t = await client.call(
          m.action,
          { urlId: id, attempt: m.text.attempt },
          m.text.binding,
        );
      else throw Error();
      if (t.result?.urlId !== id) throw Error();
      await client.accept(t.result, t.binding);
      return { ok: true, task: client.get(id, t.binding), binding: t.binding };
    })
    .then(reply, () =>
      reply({
        ok: false,
        error: 'Desktop request failed. Check pairing and task state.',
      }),
    );
  return true;
});
