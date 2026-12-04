// The timeline's rows: live frames from the feed plus pages fetched on scroll-up, grouped
// into request/response pairs, capped at MAX_ROWS frames in memory.
import type { ApiClient, FrameSearch } from '../api/client';
import type { FrameRowDto } from '../api/types';
import { groupKey, place, type RowGroup } from '../timeline';

export const MAX_ROWS = 50_000;
export const PAGE = 200;

/** Client-side check of a live frame against the active filter. */
export function matches(frame: FrameRowDto, filter: FrameSearch): boolean {
  if (filter.session && frame.session_id !== filter.session) return false;
  if (filter.method && frame.method !== filter.method) return false;
  if (filter.name && frame.name !== filter.name) return false;
  if (filter.status && frame.status !== filter.status) return false;
  if (filter.q) {
    // Full-text search runs in the store; for live rows, match the listing columns.
    const haystack =
      `${frame.method ?? ''} ${frame.name ?? ''} ${frame.rpc_id ?? ''}`.toLowerCase();
    return filter.q
      .toLowerCase()
      .split(/\s+/)
      .every((word) => haystack.includes(word));
  }
  return true;
}

export class FrameStore {
  groups = $state<RowGroup[]>([]);
  loading = $state(false);
  /** Older rows exist in the store. */
  hasOlder = $state(true);
  error = $state<string | null>(null);
  filter: FrameSearch = {};
  // Lookup indexes only: `groups` is the reactive state.
  // eslint-disable-next-line svelte/prefer-svelte-reactivity
  private index = new Map<number, RowGroup>();
  // eslint-disable-next-line svelte/prefer-svelte-reactivity
  private ids = new Set<number>();
  private oldest: number | null = null;

  get size(): number {
    return this.ids.size;
  }

  /** Clears and loads the newest page for `filter`. */
  async reset(api: ApiClient, filter: FrameSearch): Promise<void> {
    this.filter = filter;
    this.groups = [];
    this.index.clear();
    this.ids.clear();
    this.oldest = null;
    this.hasOlder = true;
    await this.loadOlder(api);
  }

  /** Fetches the page before the oldest row held. */
  async loadOlder(api: ApiClient): Promise<void> {
    if (this.loading || !this.hasOlder) return;
    this.loading = true;
    try {
      const page = await api.frames({
        ...this.filter,
        limit: PAGE,
        ...(this.oldest !== null ? { before: this.oldest } : {}),
      });
      for (const frame of page.items) this.add(frame);
      this.hasOlder = page.next_before !== null;
      this.error = null;
    } catch (error) {
      this.error = error instanceof Error ? error.message : String(error);
    } finally {
      this.loading = false;
    }
  }

  /** A live frame (ignored when it doesn't match the filter or is already held). */
  ingest(frame: FrameRowDto): void {
    if (matches(frame, this.filter)) this.add(frame);
  }

  add(frame: FrameRowDto): void {
    if (this.ids.has(frame.id)) return;
    this.ids.add(frame.id);
    this.oldest = this.oldest === null ? frame.id : Math.min(this.oldest, frame.id);
    const key = groupKey(frame);
    // A response can arrive before its request's group was loaded (paging): its request
    // id is the key either way.
    let group = this.index.get(key);
    if (group) {
      place(group, frame);
    } else {
      group = { key, request: null, response: null, other: null };
      place(group, frame);
      this.index.set(key, group);
      const last = this.groups.at(-1);
      let at = this.groups.length;
      if (last && last.key > key) {
        at = this.groups.findIndex((g) => g.key > key);
        if (at < 0) at = this.groups.length;
      }
      this.groups.splice(at, 0, group);
      // Keep the reactive proxy, so later `place` calls on it are tracked.
      this.index.set(key, this.groups[at] ?? group);
    }
    if (this.ids.size > MAX_ROWS) this.evictOldest();
  }

  private evictOldest(): void {
    const first = this.groups.shift();
    if (!first) return;
    this.index.delete(first.key);
    for (const frame of [first.request, first.response, first.other]) {
      if (frame) this.ids.delete(frame.id);
    }
    this.oldest = this.groups[0]?.key ?? null;
    this.hasOlder = true;
  }
}
