<!-- Edit & Replay (plan §12.1 #3, §15.5): CodeMirror with JSON lint, live/sandbox target,
     the result next to the original response. The agent receives nothing: replays carry
     synthetic ids that never reach the host. -->
<script lang="ts">
  import { onMount, untrack } from 'svelte';
  import { api as sharedApi, type ApiClient } from '../api/client';
  import type { ReplayResponseDto, ReplayTarget, SessionDto } from '../api/types';
  import { LIFECYCLE_METHODS } from '../timeline';
  import JsonView from './JsonView.svelte';

  interface Props {
    /** The recorded request. */
    request: unknown;
    /** The recorded request frame (linked in the trace). */
    frameId: number | null;
    session: SessionDto | null;
    /** The recorded response, shown next to the replay's. */
    original?: unknown;
    api?: ApiClient;
    target?: ReplayTarget;
    /** Starting text instead of the formatted request. */
    initialText?: string;
    /** A plain textarea instead of CodeMirror. */
    plain?: boolean;
  }

  let {
    request,
    frameId,
    session,
    original = undefined,
    api = sharedApi,
    target = $bindable('live'),
    initialText,
    plain = false,
  }: Props = $props();

  let text = $state(untrack(() => initialText ?? JSON.stringify(request, null, 2)));
  let host = $state<HTMLDivElement | null>(null);
  let editorFailed = $state(false);
  let busy = $state(false);
  let result = $state<ReplayResponseDto | null>(null);
  let failure = $state<string | null>(null);

  const parsed = $derived.by((): { ok: true; value: unknown } | { ok: false; error: string } => {
    try {
      return { ok: true, value: JSON.parse(text) };
    } catch (error) {
      return { ok: false, error: error instanceof Error ? error.message : String(error) };
    }
  });
  const method = $derived.by(() => {
    if (!parsed.ok || typeof parsed.value !== 'object' || parsed.value === null) return null;
    const m = (parsed.value as { method?: unknown }).method;
    return typeof m === 'string' ? m : null;
  });
  const liveBlocked = $derived(
    !session?.replayable
      ? 'the session has ended'
      : method !== null && LIFECYCLE_METHODS.has(method)
        ? `${method} can only be replayed in a sandbox`
        : null,
  );
  const canReplay = $derived(
    parsed.ok && !busy && session !== null && !(target === 'live' && liveBlocked !== null),
  );

  $effect(() => {
    if (liveBlocked !== null && untrack(() => target) === 'live') target = 'sandbox';
  });

  onMount(() => {
    if (plain) return;
    let cancelled = false;
    let destroy: (() => void) | null = null;
    void (async () => {
      try {
        const [{ EditorView, basicSetup }, { json, jsonParseLinter }, { linter, lintGutter }] =
          await Promise.all([
            import('codemirror'),
            import('@codemirror/lang-json'),
            import('@codemirror/lint'),
          ]);
        if (cancelled || !host) return;
        const view = new EditorView({
          doc: text,
          parent: host,
          extensions: [
            basicSetup,
            json(),
            linter(jsonParseLinter()),
            lintGutter(),
            EditorView.updateListener.of((update) => {
              if (update.docChanged) text = update.state.doc.toString();
            }),
          ],
        });
        destroy = () => view.destroy();
      } catch {
        editorFailed = true;
      }
    })();
    return () => {
      cancelled = true;
      destroy?.();
    };
  });

  async function replay(): Promise<void> {
    if (!canReplay || !session || !parsed.ok) return;
    busy = true;
    failure = null;
    try {
      result = await api.replay(session.id, { frame_id: frameId, request: parsed.value, target });
    } catch (error) {
      failure = error instanceof Error ? error.message : String(error);
    } finally {
      busy = false;
    }
  }
</script>

<section class="flex flex-col gap-2" aria-label="Edit and replay">
  {#if plain || editorFailed}
    <textarea
      bind:value={text}
      aria-label="Request JSON"
      spellcheck="false"
      rows="12"
      class="w-full rounded border border-slate-300 bg-transparent p-2 font-mono text-xs dark:border-slate-700"
    ></textarea>
  {:else}
    <div
      bind:this={host}
      class="max-h-96 overflow-auto rounded border border-slate-300 text-xs dark:border-slate-700"
    ></div>
  {/if}
  {#if !parsed.ok}
    <p class="json-error text-xs text-rose-600" role="alert">Invalid JSON: {parsed.error}</p>
  {/if}
  <div class="flex items-center gap-3 text-sm">
    <fieldset class="flex gap-2" aria-label="Replay target">
      <label class="flex items-center gap-1" title={liveBlocked ?? 'through the live session'}>
        <input
          type="radio"
          name="target"
          value="live"
          bind:group={target}
          disabled={liveBlocked !== null}
        /> Live
      </label>
      <label class="flex items-center gap-1" title="in a fresh sandboxed server">
        <input type="radio" name="target" value="sandbox" bind:group={target} /> Sandbox
      </label>
    </fieldset>
    <button
      type="button"
      class="rounded bg-primary px-3 py-1 text-primary-foreground disabled:opacity-40"
      disabled={!canReplay}
      onclick={replay}
    >
      {#if busy}<span class="spinner inline-block animate-spin">◌</span> Replaying…{:else}Replay{/if}
    </button>
    {#if liveBlocked}<span class="text-xs text-muted-foreground">Live disabled: {liveBlocked}</span>{/if}
  </div>
  {#if failure}<p class="text-sm text-rose-600" role="alert">{failure}</p>{/if}
  {#if result}
    <div class="grid grid-cols-2 gap-3" data-testid="replay-compare">
      <div>
        <h4 class="mb-1 text-xs font-semibold text-muted-foreground uppercase">Original response</h4>
        {#if original === undefined}<p class="text-xs text-muted-foreground">none recorded</p>{:else}
          <JsonView value={original} />{/if}
      </div>
      <div>
        <h4 class="mb-1 text-xs font-semibold text-muted-foreground uppercase">Replay result</h4>
        <JsonView value={result.response} />
      </div>
    </div>
  {/if}
</section>
