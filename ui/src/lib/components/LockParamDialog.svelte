<!-- Lock one parameter of a tool (plan §9.3.2): the parameter, the value (or a
     `${ctx:…}` / `${env:…}` reference) and whether the host sees it at all. Submitting
     opens the DiffModal with a LockParam op. -->
<script lang="ts">
  import type { ApiClient } from '../api/client';
  import type { PolicyOp } from '../api/types';
  import DiffModal from './DiffModal.svelte';

  interface Props {
    api: ApiClient;
    server: string;
    tool: string;
    /** The tool's parameter names (from its schema), for suggestions. */
    params?: string[];
    onclose: () => void;
    onapplied?: (sha: string) => void;
  }

  let { api, server, tool, params = [], onclose, onapplied }: Props = $props();

  let param = $state('');
  let value = $state('');
  let hide = $state(true);
  let ops = $state<PolicyOp[] | null>(null);

  $effect(() => {
    if (!param && params.length) param = params[0] ?? '';
  });

  const valid = $derived(param.trim() !== '' && value !== '');

  function submit(event: SubmitEvent): void {
    event.preventDefault();
    if (!valid) return;
    ops = [{ op: 'lock_param', server, tool, param: param.trim(), value, hide }];
  }
</script>

{#if ops}
  <DiffModal
    {api}
    {ops}
    title={`Lock ${tool}.${param}`}
    onclose={() => {
      ops = null;
      onclose();
    }}
    {onapplied}
  />
{:else}
  <div class="fixed inset-0 z-50 flex items-center justify-center bg-black/40">
    <div
      role="dialog"
      aria-modal="true"
      aria-label="Lock parameter"
      class="w-[min(28rem,95vw)] rounded-lg border border-border bg-background p-4 shadow-xl"
    >
      <form class="flex flex-col gap-3" onsubmit={submit}>
        <h2 class="text-base font-semibold">Lock a parameter of <code>{tool}</code></h2>
        <label class="flex flex-col gap-1 text-sm">
          Parameter
          <input
            class="rounded border border-border bg-background px-2 py-1 font-mono"
            list="lock-param-names"
            bind:value={param}
            placeholder="tenant_id or /filter/region"
          />
          <datalist id="lock-param-names">
            {#each params as name (name)}<option value={name}></option>{/each}
          </datalist>
        </label>
        <label class="flex flex-col gap-1 text-sm">
          Value
          <input
            class="rounded border border-border bg-background px-2 py-1 font-mono"
            bind:value
            placeholder={'acme, or ${ctx:tenant}'}
          />
        </label>
        <label class="flex items-center gap-2 text-sm">
          <input type="checkbox" bind:checked={hide} />
          Hide it from the host (the model never sees or sets it)
        </label>
        <div class="flex justify-end gap-2">
          <button
            type="button"
            class="rounded border border-border px-3 py-1 text-sm"
            onclick={onclose}
          >
            Cancel
          </button>
          <button
            type="submit"
            class="rounded bg-primary px-3 py-1 text-sm text-primary-foreground disabled:opacity-50"
            disabled={!valid}
          >
            Preview
          </button>
        </div>
      </form>
    </div>
  </div>
{/if}
