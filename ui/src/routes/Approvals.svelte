<!-- Approvals (plan §12.1 #6, §15.6): held calls waiting for a human. Approve, deny, or
     edit the arguments and approve (the edited call is checked again by every floor and
     policy rule). Each button submits once. -->
<script lang="ts">
  import { onMount, untrack } from 'svelte';
  import type { ApiClient } from '../lib/api/client';
  import type { ApprovalDto, WsEvent } from '../lib/api/types';
  import JsonEditor from '../lib/components/JsonEditor.svelte';
  import JsonView from '../lib/components/JsonView.svelte';
  import Reveal from '../lib/components/Reveal.svelte';

  interface Props {
    api: ApiClient;
    /** The live feed (`hold_pending` / `hold_resolved`). */
    feed?: { onEvent(listener: (event: WsEvent) => void): () => void } | null;
    /** Milliseconds since the epoch (tests). */
    now?: () => number;
    /** A plain textarea instead of CodeMirror (tests). */
    plainEditor?: boolean;
  }

  let { api, feed = null, now = () => Date.now(), plainEditor = false }: Props = $props();

  let items = $state<ApprovalDto[]>([]);
  let error = $state<string | null>(null);
  let loaded = $state(false);
  /** Holds with a decision in flight. */
  let busy = $state<Record<string, boolean>>({});
  /** Holds whose arguments are being edited, with the editor text. */
  let editing = $state<Record<string, string>>({});
  let clock = $state(untrack(() => now()));

  async function load(): Promise<void> {
    try {
      const list = await api.approvals();
      items = list?.items ?? [];
      error = null;
    } catch (e) {
      error = e instanceof Error ? e.message : String(e);
    } finally {
      loaded = true;
    }
  }

  onMount(() => {
    void load();
    const timer = setInterval(() => (clock = now()), 1000);
    const off = feed?.onEvent((event) => {
      if (event.type === 'hold_pending') void load();
      if (event.type === 'hold_resolved') {
        items = items.filter((i) => i.hold_id !== event.hold_id);
      }
    });
    return () => {
      clearInterval(timer);
      off?.();
    };
  });

  function remaining(item: ApprovalDto): string {
    if (item.expires_at === null) return '';
    const seconds = Math.max(0, Math.round((item.expires_at / 1000 - clock) / 1000));
    const m = Math.floor(seconds / 60);
    const s = seconds % 60;
    return m > 0 ? `${m}m ${String(s).padStart(2, '0')}s` : `${s}s`;
  }

  function parsedEdit(id: string): { ok: true; value: unknown } | { ok: false; error: string } {
    try {
      const value: unknown = JSON.parse(editing[id] ?? '');
      if (value === null || typeof value !== 'object' || Array.isArray(value)) {
        return { ok: false, error: 'arguments must be a JSON object' };
      }
      return { ok: true, value };
    } catch (e) {
      return { ok: false, error: e instanceof Error ? e.message : String(e) };
    }
  }

  async function decide(item: ApprovalDto, approve: boolean, edited = false): Promise<void> {
    const id = item.hold_id;
    if (busy[id]) return;
    const body: { decision: string; edited_args?: unknown } = {
      decision: approve ? 'approve' : 'deny',
    };
    if (edited) {
      const parsed = parsedEdit(id);
      if (!parsed.ok) return;
      body.edited_args = parsed.value;
    }
    busy = { ...busy, [id]: true };
    error = null;
    try {
      await api.decide(id, body);
      items = items.filter((i) => i.hold_id !== id);
      const { [id]: _, ...rest } = editing;
      editing = rest;
    } catch (e) {
      error = e instanceof Error ? e.message : String(e);
      busy = { ...busy, [id]: false };
    }
  }

  function toggleEdit(item: ApprovalDto): void {
    if (item.hold_id in editing) {
      const { [item.hold_id]: _, ...rest } = editing;
      editing = rest;
    } else {
      editing = { ...editing, [item.hold_id]: JSON.stringify(item.args, null, 2) };
    }
  }
</script>

<section class="flex flex-col gap-3 p-4" aria-label="Approvals">
  <h2 class="text-lg font-semibold">Approvals</h2>
  {#if error}<p class="text-sm text-rose-600" role="alert">{error}</p>{/if}
  {#if loaded && items.length === 0}
    <p class="text-sm text-muted-foreground">No calls are waiting for approval.</p>
  {/if}
  <ul class="flex flex-col gap-3">
    {#each items as item (item.hold_id)}
      {@const inFlight = busy[item.hold_id] === true}
      {@const isEditing = item.hold_id in editing}
      <li class="rounded border border-border p-3" aria-label="Held call {item.tool}">
        <div class="flex flex-wrap items-center gap-2 text-sm">
          <span class="font-mono font-semibold">
            <Reveal text={item.server} />.<Reveal text={item.tool} />
          </span>
          <span class="text-xs text-muted-foreground">rule <code>{item.rule}</code></span>
          <span class="flex-1"></span>
          <span class="countdown font-mono text-xs" title="then {item.on_timeout}">
            {remaining(item)} left · then {item.on_timeout}
          </span>
        </div>
        <div class="mt-2 font-mono text-xs"><JsonView value={item.args} label="arguments" /></div>
        {#if isEditing}
          <div class="mt-2">
            <JsonEditor
              bind:text={() => editing[item.hold_id] ?? '', (v) => (editing[item.hold_id] = v)}
              label="Edited arguments for {item.tool}"
              plain={plainEditor}
            />
            {#if (editing[item.hold_id] ?? '').includes('[REDACTED')}
              <p class="text-xs text-muted-foreground">
                Leave <code>[REDACTED]</code> values as shown to keep the original secret, or replace
                the whole value.
              </p>
            {/if}
            {#if !parsedEdit(item.hold_id).ok}
              <p class="text-xs text-rose-600" role="alert">
                {(parsedEdit(item.hold_id) as { error: string }).error}
              </p>
            {/if}
          </div>
        {/if}
        <div class="mt-2 flex gap-2 text-sm">
          {#if isEditing}
            <button
              type="button"
              class="rounded bg-primary px-3 py-1 text-primary-foreground disabled:opacity-50"
              disabled={inFlight || !parsedEdit(item.hold_id).ok}
              onclick={() => decide(item, true, true)}
            >
              Approve edited
            </button>
          {:else}
            <button
              type="button"
              class="rounded bg-primary px-3 py-1 text-primary-foreground disabled:opacity-50"
              disabled={inFlight}
              onclick={() => decide(item, true)}
            >
              Approve
            </button>
          {/if}
          <button
            type="button"
            class="rounded border border-input px-3 py-1 disabled:opacity-50"
            disabled={inFlight}
            onclick={() => decide(item, false)}
          >
            Deny
          </button>
          <button
            type="button"
            class="rounded border border-input px-3 py-1 disabled:opacity-50"
            disabled={inFlight}
            onclick={() => toggleEdit(item)}
          >
            {isEditing ? 'Cancel edit' : 'Edit & approve'}
          </button>
        </div>
      </li>
    {/each}
  </ul>
</section>
