<!-- The traffic timeline (plan §12.1 #2): virtualized, one row per request/response pair. -->
<script lang="ts">
  import { createVirtualizer } from '@tanstack/svelte-virtual';
  import { tick } from 'svelte';
  import { get } from 'svelte/store';
  import type { ApiClient } from '../api/client';
  import type { FrameStore } from '../stores/frames.svelte';
  import {
    formatLatency,
    formatSize,
    formatTime,
    groupStatus,
    lead,
    type RowGroup,
  } from '../timeline';
  import Reveal from './Reveal.svelte';
  import StatusBadge from './StatusBadge.svelte';

  interface Props {
    store: FrameStore;
    api: ApiClient;
    onselect?: (frameId: number) => void;
  }

  let { store, api, onselect }: Props = $props();

  const ROW_HEIGHT = 28;
  let scroller = $state<HTMLDivElement | null>(null);
  // Auto-scroll only while the user is at the bottom.
  let atBottom = true;

  const virtualizer = createVirtualizer<HTMLDivElement, HTMLDivElement>({
    count: 0,
    getScrollElement: () => scroller,
    estimateSize: () => ROW_HEIGHT,
    overscan: 24,
  });

  $effect(() => {
    const count = store.groups.length;
    if (!scroller) return;
    // `get`, not `$virtualizer`: setOptions updates the store, which must not re-run this.
    const instance = get(virtualizer);
    instance.setOptions({ count });
    if (atBottom && count > 0) {
      void tick().then(() => get(virtualizer).scrollToIndex(count - 1, { align: 'end' }));
    }
  });

  async function onscroll(): Promise<void> {
    const el = scroller;
    if (!el) return;
    atBottom = el.scrollTop + el.clientHeight >= el.scrollHeight - 4;
    if (el.scrollTop < ROW_HEIGHT * 8 && store.hasOlder && !store.loading) {
      const before = el.scrollHeight;
      await store.loadOlder(api);
      await tick();
      el.scrollTop += el.scrollHeight - before;
    }
  }

  function direction(group: RowGroup): string {
    if (group.request && group.response) return '⇄';
    const frame = lead(group);
    return frame?.direction === 'server_to_host' ? '←' : '→';
  }

  function size(group: RowGroup): number {
    return (group.request?.size ?? 0) + (group.response?.size ?? 0) + (group.other?.size ?? 0);
  }

  function open(group: RowGroup): void {
    const frame = lead(group);
    if (frame) onselect?.(frame.id);
  }
</script>

<div class="flex h-full min-h-0 flex-col text-sm">
  <div
    class="grid grid-cols-[7rem_2rem_minmax(8rem,1fr)_minmax(6rem,1fr)_5rem_6rem_5rem_5rem] gap-2 border-b border-slate-200 px-3 py-1 text-xs font-semibold text-muted-foreground dark:border-slate-800"
    role="row"
  >
    <span>time</span><span></span><span>method</span><span>tool / name</span><span>id</span><span
      >status</span
    ><span class="text-right">latency</span><span class="text-right">size</span>
  </div>
  <div bind:this={scroller} {onscroll} class="min-h-0 flex-1 overflow-y-auto" role="grid">
    {#if store.groups.length === 0}
      <p class="p-3 text-muted-foreground">
        {store.loading ? 'Loading…' : store.error ? store.error : 'No frames match.'}
      </p>
    {/if}
    <div class="relative w-full" style="height: {$virtualizer.getTotalSize()}px">
      {#each $virtualizer.getVirtualItems() as item (item.key)}
        {@const group = store.groups[item.index]}
        {#if group}
          {@const frame = lead(group)}
          <button
            type="button"
            class="absolute right-0 left-0 grid grid-cols-[7rem_2rem_minmax(8rem,1fr)_minmax(6rem,1fr)_5rem_6rem_5rem_5rem] items-center gap-2 px-3 text-left font-mono text-xs hover:bg-accent"
            style="top: {item.start}px; height: {item.size}px"
            onclick={() => open(group)}
          >
            <span>{frame ? formatTime(frame.ts_us) : ''}</span>
            <span aria-hidden="true">{direction(group)}</span>
            <span class="truncate"><Reveal text={frame?.method ?? frame?.kind ?? ''} /></span>
            <span class="truncate"><Reveal text={frame?.name ?? ''} /></span>
            <span class="truncate">{frame?.rpc_id ?? ''}</span>
            <span><StatusBadge status={groupStatus(group)} /></span>
            <span class="text-right">{formatLatency(group.response?.latency_us ?? null)}</span>
            <span class="text-right">{formatSize(size(group))}</span>
          </button>
        {/if}
      {/each}
    </div>
  </div>
</div>
