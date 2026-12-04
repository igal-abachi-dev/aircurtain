// Timeline logic (plan §12.1 #2): request/response pairing and status colors.
import type { FrameRowDto } from './api/types';

/** One timeline row: a request with its response, or a lone frame. */
export interface RowGroup {
  key: number;
  request: FrameRowDto | null;
  response: FrameRowDto | null;
  /** A frame that is neither (a notification, or an unpaired response). */
  other: FrameRowDto | null;
}

/**
 * The group a frame belongs to. The store links a response to its request (`pair_id` on
 * both rows), and ids grow, so the request's id (the smaller) names the pair. A request
 * delivered before its response has no `pair_id` yet: its own id is the same key.
 */
export function groupKey(frame: FrameRowDto): number {
  return frame.pair_id === null ? frame.id : Math.min(frame.id, frame.pair_id);
}

function isResponse(frame: FrameRowDto): boolean {
  return frame.kind === 'response' || frame.kind === 'error_response';
}

/** Puts `frame` into `group`. */
export function place(group: RowGroup, frame: FrameRowDto): void {
  if (frame.kind === 'request') group.request = frame;
  else if (isResponse(frame) && frame.pair_id !== null) group.response = frame;
  else group.other = frame;
}

/** Groups frames (any order) into rows sorted by key. */
export function groupRows(frames: FrameRowDto[]): RowGroup[] {
  const groups = new Map<number, RowGroup>();
  for (const frame of frames) {
    const key = groupKey(frame);
    let group = groups.get(key);
    if (!group) {
      group = { key, request: null, response: null, other: null };
      groups.set(key, group);
    }
    place(group, frame);
  }
  return [...groups.values()].sort((a, b) => a.key - b.key);
}

/** The frame that represents the row (the request, else whatever it holds). */
export function lead(group: RowGroup): FrameRowDto | null {
  return group.request ?? group.other ?? group.response;
}

/** The row's status: the most severe of its frames. */
export function groupStatus(group: RowGroup): string {
  const order = ['denied', 'held', 'mutated', 'mocked', 'synthetic', 'dropped', 'allowed'];
  const statuses = [group.request, group.response, group.other]
    .filter((f): f is FrameRowDto => f !== null)
    .map((f) => f.status);
  return order.find((s) => statuses.includes(s)) ?? statuses[0] ?? 'allowed';
}

/** Tailwind classes for each frame status (plan §12.1: one color per status). */
export const STATUS_CLASSES: Record<string, string> = {
  allowed: 'bg-emerald-100 text-emerald-800 dark:bg-emerald-900/50 dark:text-emerald-200',
  mutated: 'bg-violet-100 text-violet-800 dark:bg-violet-900/50 dark:text-violet-200',
  denied: 'bg-red-100 text-red-800 dark:bg-red-900/50 dark:text-red-200',
  held: 'bg-amber-100 text-amber-800 dark:bg-amber-900/50 dark:text-amber-200',
  mocked: 'bg-sky-100 text-sky-800 dark:bg-sky-900/50 dark:text-sky-200',
  synthetic: 'bg-slate-200 text-slate-700 dark:bg-slate-700 dark:text-slate-200',
  dropped: 'bg-zinc-300 text-zinc-700 dark:bg-zinc-700 dark:text-zinc-200',
};

export function statusClass(status: string): string {
  return STATUS_CLASSES[status] ?? STATUS_CLASSES.synthetic ?? '';
}

/** `12:34:56.789` in local time. */
export function formatTime(tsUs: number): string {
  const date = new Date(tsUs / 1000);
  const pad = (n: number, w = 2) => String(n).padStart(w, '0');
  return `${pad(date.getHours())}:${pad(date.getMinutes())}:${pad(date.getSeconds())}.${pad(date.getMilliseconds(), 3)}`;
}

export function formatLatency(us: number | null): string {
  if (us === null) return '';
  return us >= 1_000_000 ? `${(us / 1_000_000).toFixed(2)} s` : `${(us / 1000).toFixed(1)} ms`;
}

export function formatSize(bytes: number): string {
  return bytes >= 1024 ? `${(bytes / 1024).toFixed(1)} KB` : `${bytes} B`;
}

/** Methods that live replay refuses (`Method::is_lifecycle` in ac-proto). */
export const LIFECYCLE_METHODS = new Set([
  'initialize',
  'notifications/initialized',
  'server/discover',
]);
