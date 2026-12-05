<!-- Every policy write goes through this (plan §9.3.4, §15.8): preview the exact diff of
     mcp-policy.yaml, then Apply with the hash the preview was made from. A file changed
     on disk in between is a 409: the user reloads the preview instead of overwriting. -->
<script lang="ts">
  import { onMount } from 'svelte';
  import { ApiFailure, type ApiClient } from '../api/client';
  import type { PolicyOp, Preview } from '../api/types';
  import Reveal from './Reveal.svelte';

  interface Props {
    api: ApiClient;
    ops: PolicyOp[];
    title?: string;
    onclose: () => void;
    onapplied?: (sha: string) => void;
  }

  let { api, ops, title = 'Policy change', onclose, onapplied }: Props = $props();

  let preview = $state<Preview | null>(null);
  let error = $state<string | null>(null);
  let conflict = $state(false);
  let busy = $state(false);

  const CONFLICT_MESSAGE = 'file changed on disk — reload preview';

  async function load(): Promise<void> {
    busy = true;
    error = null;
    conflict = false;
    try {
      preview = await api.policyPreview(ops);
    } catch (e) {
      preview = null;
      error = e instanceof Error ? e.message : String(e);
    } finally {
      busy = false;
    }
  }

  async function apply(): Promise<void> {
    if (preview?.kind !== 'patch') return;
    busy = true;
    error = null;
    try {
      const done = await api.policyApply(ops, preview.base_sha);
      onapplied?.(done.sha);
      onclose();
    } catch (e) {
      if (e instanceof ApiFailure && e.status === 409) {
        conflict = true;
      } else {
        error = e instanceof Error ? e.message : String(e);
      }
    } finally {
      busy = false;
    }
  }

  function lineClass(line: string): string {
    if (line.startsWith('+++') || line.startsWith('---')) return 'text-muted-foreground';
    if (line.startsWith('+'))
      return 'bg-emerald-100 text-emerald-900 dark:bg-emerald-950 dark:text-emerald-100';
    if (line.startsWith('-'))
      return 'bg-rose-100 text-rose-900 dark:bg-rose-950 dark:text-rose-100';
    if (line.startsWith('@@')) return 'text-sky-700 dark:text-sky-300';
    return '';
  }

  onMount(() => {
    void load();
  });
</script>

<div class="fixed inset-0 z-50 flex items-center justify-center bg-black/40">
  <div
    role="dialog"
    aria-modal="true"
    aria-label={title}
    class="flex max-h-[85vh] w-[min(56rem,95vw)] flex-col gap-3 rounded-lg border border-border bg-background p-4 shadow-xl"
  >
    <h2 class="text-base font-semibold">{title}</h2>
    {#if busy && !preview}
      <p class="text-sm text-muted-foreground">Preparing the preview…</p>
    {/if}
    {#if preview?.kind === 'patch'}
      <pre
        class="diff min-h-0 flex-1 overflow-auto rounded border border-border p-2 font-mono text-xs"
        aria-label="Diff">{#each preview.diff.split('\n') as line, i (i)}<div
            class={lineClass(line)}><Reveal text={line || ' '} /></div>{/each}</pre>
    {:else if preview?.kind === 'snippet'}
      <p class="text-sm">
        aircurtain can't edit the file safely ({preview.reason}). Paste this into
        <code>mcp-policy.yaml</code>:
      </p>
      <pre
        class="min-h-0 flex-1 overflow-auto rounded border border-border p-2 font-mono text-xs"
        aria-label="Snippet"><Reveal text={preview.yaml} /></pre>
    {/if}
    {#if conflict}
      <p role="alert" class="text-sm text-amber-700 dark:text-amber-300">{CONFLICT_MESSAGE}</p>
    {/if}
    {#if error}
      <p role="alert" class="text-sm text-rose-700 dark:text-rose-300">{error}</p>
    {/if}
    <div class="flex justify-end gap-2">
      {#if conflict}
        <button type="button" class="rounded border border-border px-3 py-1 text-sm" onclick={load}>
          Reload preview
        </button>
      {/if}
      <button
        type="button"
        class="rounded border border-border px-3 py-1 text-sm"
        onclick={onclose}
      >
        Cancel
      </button>
      <button
        type="button"
        class="rounded bg-primary px-3 py-1 text-sm text-primary-foreground disabled:opacity-50"
        disabled={busy || conflict || preview?.kind !== 'patch'}
        onclick={apply}
      >
        Apply
      </button>
    </div>
  </div>
</div>
