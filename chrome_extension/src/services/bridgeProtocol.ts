export const validId = (id: unknown): id is string =>
  typeof id === 'string' && /^[A-Za-z0-9_-]{1,128}$/.test(id);
export type Status =
  'pending' | 'queued' | 'downloading' | 'completed' | 'failed' | 'cancelled';
export interface Task {
  urlId: string;
  attempt: number;
  revision: number;
  status: Status;
  percent: number;
  error: string | null;
}
export function task(t: any): t is Task {
  return (
    !!t &&
    Object.keys(t).every((k) =>
      ['urlId', 'attempt', 'revision', 'status', 'percent', 'error'].includes(
        k,
      ),
    ) &&
    validId(t.urlId) &&
    Number.isSafeInteger(t.attempt) &&
    t.attempt > 0 &&
    Number.isSafeInteger(t.revision) &&
    t.revision >= 0 &&
    [
      'pending',
      'queued',
      'downloading',
      'completed',
      'failed',
      'cancelled',
    ].includes(t.status) &&
    Number.isInteger(t.percent) &&
    t.percent >= 0 &&
    t.percent <= 100 &&
    (t.error === null ||
      (typeof t.error === 'string' && t.error.length <= 1024))
  );
}
export function newer(t: Task, old?: Task) {
  return (
    !old ||
    t.attempt > old.attempt ||
    (t.attempt === old.attempt && t.revision > old.revision)
  );
}
