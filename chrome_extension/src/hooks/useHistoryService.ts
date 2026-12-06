import { useEffect, useState } from 'react';
import { DownloadObject } from '../services/Observer';
import { Task, newer, task } from '../services/bridgeProtocol';

export const useHistoryService = (
  item: DownloadObject,
  _isPlaylist: boolean,
) => {
  const { urlId, url } = item;
  const [saved, setSaved] = useState(false),
    [last, setTask] = useState<Task & { binding: string }>(),
    [notice, setNotice] = useState('');
  const accept = (t: unknown, binding: unknown) => {
    if (task(t) && t.urlId === urlId && typeof binding === 'string')
      setTask((old) =>
        old?.binding !== binding || newer(t, old) ? { ...t, binding } : old,
      );
  };
  useEffect(() => {
    let alive = true;
    setTask(undefined);
    setNotice('');
    const listener = (m: any) => {
      if (m.action === 'download_status') accept(m.text.task, m.text.binding);
      else if (m.action === 'bridge_changed') setTask(undefined);
    };
    const changed = (
      changes: Record<string, chrome.storage.StorageChange>,
      area: string,
    ) => {
      if (area === 'local' && changes.history)
        setSaved(!!changes.history.newValue?.data?.includes(urlId));
    };
    chrome.runtime.onMessage.addListener(listener);
    chrome.storage.onChanged.addListener(changed);
    void chrome.runtime
      .sendMessage({ action: 'check', text: urlId })
      .then((r) => {
        if (alive && r) {
          setSaved(!!r.success);
          accept(r.task, r.binding);
        }
      })
      .catch(() => {});
    return () => {
      alive = false;
      chrome.runtime.onMessage.removeListener(listener);
      chrome.storage.onChanged.removeListener(changed);
    };
  }, [urlId]);
  const saveHistory = async () => {
    try {
      const r = await chrome.runtime.sendMessage({
        action: 'save_history',
        text: { urlId },
      });
      if (typeof r?.success !== 'boolean') throw Error();
      setSaved(r.success);
      setNotice('');
    } catch {
      setNotice('Could not change mark');
    }
  };
  const isDownloading =
    last !== undefined &&
    ['pending', 'queued', 'downloading'].includes(last.status);
  const download = async () => {
    if (isDownloading && !window.confirm('Stop this download?')) return;
    const action = isDownloading
      ? 'stop_download'
      : last?.status === 'failed' || last?.status === 'cancelled'
        ? 'retry'
        : 'download';
    try {
      const r = await chrome.runtime.sendMessage({
        action,
        text: { urlId, url, attempt: last?.attempt, binding: last?.binding },
      });
      if (!r?.ok) throw Error();
      setNotice('');
      accept(r.task, r.binding);
    } catch {
      setNotice('Desktop unavailable. Check pairing and task state.');
    }
  };
  return {
    saved,
    isDownloading,
    percent: last?.percent ?? 0,
    saveHistory,
    download,
    notice: notice || last?.error || last?.status || '',
  };
};
