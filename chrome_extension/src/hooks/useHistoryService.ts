import { useEffect, useRef, useState } from 'react';
import { DownloadObject } from '../services/Observer';
import { State, advances, task, validClock } from '../services/bridgeProtocol';

export const useHistoryService = (
  item: DownloadObject,
  _isPlaylist: boolean,
) => {
  const { urlId, url } = item;
  const element = useRef<HTMLDivElement>(null);
  const generation = useRef(0);
  const owner = useRef<string | null>();
  const [saved, setSaved] = useState(false),
    [observed, setObserved] = useState<{ state: State; binding: string }>(),
    [notice, setNotice] = useState('');
  const last = observed?.state.task;
  const accept = (state: State, binding: string) => {
    if (owner.current !== undefined && owner.current !== binding) return;
    owner.current = binding;
    setObserved((old) =>
      !old || old.binding !== binding || advances(state, old.state)
        ? { state, binding }
        : old,
    );
  };
  useEffect(() => {
    let alive = true,
      badgeVersion = 0;
    owner.current = undefined;
    setObserved(undefined);
    setNotice('');
    const check = async (action: 'check' | 'task_state') => {
      const g = generation.current,
        badge = badgeVersion;
      const r = await chrome.runtime.sendMessage({ action, text: urlId });
      if (!alive || !r || !element.current?.isConnected) return;
      if (typeof r.success === 'boolean' && badge === badgeVersion)
        setSaved(r.success);
      if (g !== generation.current || typeof r.binding !== 'string') return;
      if (task(r.task) && r.task.urlId === urlId)
        accept({ task: r.task }, r.binding);
      else if (r.task === null && validClock(r.throughAttempt))
        accept({ task: null, throughAttempt: r.throughAttempt }, r.binding);
    };
    const listener = (m: any) => {
      if (!element.current?.isConnected) return;
      const p = m.text;
      if (
        m.action === 'bridge_changed' ||
        (m.action === 'refresh_tasks' &&
          typeof p?.binding === 'string' &&
          p.binding !== owner.current)
      ) {
        generation.current++;
        owner.current = typeof p?.binding === 'string' ? p.binding : null;
        setObserved(undefined);
        setNotice('');
      }
      if (m.action === 'refresh_tasks') {
        void check('task_state').catch(() => {});
      } else if (typeof p?.binding === 'string') {
        if (
          m.action === 'download_status' &&
          task(p.task) &&
          p.task.urlId === urlId
        )
          accept({ task: p.task }, p.binding);
        if (
          m.action === 'download_removed' &&
          p.urlId === urlId &&
          validClock(p.throughAttempt)
        )
          accept({ task: null, throughAttempt: p.throughAttempt }, p.binding);
      }
    };
    const changed = (
      changes: Record<string, chrome.storage.StorageChange>,
      area: string,
    ) => {
      if (area === 'local' && changes.history) {
        badgeVersion++;
        setSaved(!!changes.history.newValue?.data?.includes(urlId));
      }
    };
    chrome.runtime.onMessage.addListener(listener);
    chrome.storage.onChanged.addListener(changed);
    void check('check').catch(() => {});
    return () => {
      alive = false;
      generation.current++;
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
    !!last && ['pending', 'queued', 'downloading'].includes(last.status);
  const download = async () => {
    const g = generation.current;
    if (isDownloading && !window.confirm('Stop this download?')) return;
    const action = isDownloading
      ? 'stop_download'
      : last?.status === 'failed' || last?.status === 'cancelled'
      ? 'retry'
      : 'download';
    try {
      const r = await chrome.runtime.sendMessage({
        action,
        text: {
          urlId,
          url,
          attempt: last?.attempt,
          binding: last ? observed.binding : undefined,
        },
      });
      if (g !== generation.current) return;
      if (
        !r?.ok ||
        !task(r.task) ||
        r.task.urlId !== urlId ||
        typeof r.binding !== 'string'
      )
        throw Error();
      setNotice('');
      accept({ task: r.task }, r.binding);
    } catch {
      setNotice('Desktop unavailable. Check pairing and task state.');
    }
  };
  return {
    element,
    saved,
    isDownloading,
    percent: last?.percent ?? 0,
    saveHistory,
    download,
    notice: notice || last?.error || last?.status || '',
  };
};
