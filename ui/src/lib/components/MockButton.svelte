<!-- "Mock this response" (plan §12.1 #3): turns a recorded tools/call and its result into
     a mock rule on the live session, so the next matching call is answered without the
     server. Exact arguments by default; Subset matches calls that contain them. -->
<script lang="ts">
  import type { ApiClient } from '../api/client';

  interface Props {
    api: ApiClient;
    session: string;
    /** The recorded `tools/call` request body. */
    request: unknown;
    /** The recorded response body. */
    response: unknown;
    /** Whether the session can take a mock (it is live). */
    live?: boolean;
  }

  let { api, session, request, response, live = true }: Props = $props();

  let mode = $state<'exact' | 'subset'>('exact');
  let busy = $state(false);
  let created = $state<string | null>(null);
  let error = $state<string | null>(null);

  function field(value: unknown, key: string): unknown {
    return value && typeof value === 'object' ? (value as Record<string, unknown>)[key] : undefined;
  }

  const params = $derived(field(request, 'params'));
  const tool = $derived(field(params, 'name'));
  const args = $derived(field(params, 'arguments') ?? {});
  const result = $derived(field(response, 'result'));
  const usable = $derived(
    field(request, 'method') === 'tools/call' && typeof tool === 'string' && result !== undefined,
  );

  async function create(): Promise<void> {
    if (busy || !usable || typeof tool !== 'string') return;
    busy = true;
    error = null;
    try {
      const done = await api.createMock(session, {
        tool,
        args: mode === 'exact' ? { exact: args } : { subset: args },
        result,
      });
      created = done.id;
    } catch (e) {
      error = e instanceof Error ? e.message : String(e);
    } finally {
      busy = false;
    }
  }
</script>

{#if usable}
  <span class="inline-flex items-center gap-1 text-xs">
    <select
      class="rounded border border-input bg-background px-1 py-0.5"
      aria-label="Argument match"
      bind:value={mode}
    >
      <option value="exact">Exact args</option>
      <option value="subset">Subset args</option>
    </select>
    <button
      type="button"
      class="rounded border border-input px-2 py-0.5 disabled:opacity-50"
      disabled={busy || !live}
      title={live ? undefined : 'mocks apply to a running session'}
      onclick={create}
    >
      Mock this response
    </button>
    {#if created}<span class="text-emerald-600" role="status">mock {created} added</span>{/if}
    {#if error}<span class="text-rose-600" role="alert">{error}</span>{/if}
  </span>
{/if}
