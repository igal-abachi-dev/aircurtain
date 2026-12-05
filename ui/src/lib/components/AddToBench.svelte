<!-- "Add to bench suite" (plan §12.1 #7): turns a recorded tools/call into a bench.yaml
     case (call.tool, call.args, expect no_error and output_schema_valid) to paste under
     `cases:`. -->
<script lang="ts">
  import type { ApiClient } from '../api/client';

  interface Props {
    api: ApiClient;
    /** The tools/call request frame (or its response). */
    frameId: number;
    clipboard?: Pick<Clipboard, 'writeText'>;
  }

  let {
    api,
    frameId,
    clipboard = typeof navigator === 'undefined' ? undefined : navigator.clipboard,
  }: Props = $props();

  let yaml = $state<string | null>(null);
  let busy = $state(false);
  let copied = $state(false);
  let error = $state<string | null>(null);

  async function show(): Promise<void> {
    if (busy) return;
    if (yaml !== null) {
      yaml = null;
      return;
    }
    busy = true;
    error = null;
    copied = false;
    try {
      yaml = (await api.exportCase(frameId)).yaml;
    } catch (e) {
      error = e instanceof Error ? e.message : String(e);
    } finally {
      busy = false;
    }
  }

  async function copy(): Promise<void> {
    if (yaml === null) return;
    await clipboard?.writeText(yaml);
    copied = true;
  }
</script>

<span class="inline-flex flex-col gap-1 text-xs">
  <button
    type="button"
    class="rounded border border-input px-2 py-0.5 disabled:opacity-50"
    disabled={busy}
    aria-expanded={yaml !== null}
    onclick={show}
  >
    Add to bench suite
  </button>
  {#if error}<span class="text-rose-600" role="alert">{error}</span>{/if}
</span>
{#if yaml !== null}
  <div class="basis-full rounded border border-border bg-muted p-2 text-xs">
    <div class="mb-1 flex items-center gap-2">
      <span class="text-muted-foreground">Paste under <code>cases:</code> in bench.yaml</span>
      <button type="button" class="rounded border border-input px-2 py-0.5" onclick={copy}>
        Copy
      </button>
      {#if copied}<span class="text-emerald-600" role="status">copied</span>{/if}
    </div>
    <pre class="overflow-auto font-mono" aria-label="Bench case YAML">{yaml}</pre>
  </div>
{/if}
