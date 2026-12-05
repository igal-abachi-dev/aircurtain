<!-- #/catalog/:server (plan §12.1 #4): what the server offers, what is pinned, what the
     policy lets through, and the write-back buttons. Every policy write previews a diff
     first; pins use compare-and-swap on mcp.lock.json. -->
<script lang="ts">
  import { ApiFailure, type ApiClient } from '../lib/api/client';
  import type { CatalogDto, CatalogItemDto, PolicyOp } from '../lib/api/types';
  import DiffModal from '../lib/components/DiffModal.svelte';
  import LockParamDialog from '../lib/components/LockParamDialog.svelte';
  import Reveal from '../lib/components/Reveal.svelte';

  interface Props {
    api: ApiClient;
    server: string;
  }

  let { api, server }: Props = $props();

  let catalog = $state<CatalogDto | null>(null);
  let error = $state<string | null>(null);
  let notice = $state<string | null>(null);
  let diffOps = $state<{ ops: PolicyOp[]; title: string } | null>(null);
  let lockFor = $state<CatalogItemDto | null>(null);
  let open = $state<Record<string, boolean>>({});

  async function load(): Promise<void> {
    error = null;
    try {
      catalog = await api.catalog(server);
    } catch (e) {
      error = e instanceof Error ? e.message : String(e);
    }
  }

  $effect(() => {
    void server;
    void load();
  });

  const rowKey = (item: CatalogItemDto) => `${item.kind}:${item.key}`;

  function text(value: unknown): string {
    if (value === undefined) return '(absent)';
    return typeof value === 'string' ? value : JSON.stringify(value, null, 2);
  }

  function field(def: unknown, name: string): unknown {
    return def && typeof def === 'object' ? (def as Record<string, unknown>)[name] : undefined;
  }

  function paramsOf(item: CatalogItemDto): string[] {
    const props = field(field(item.definition, 'inputSchema'), 'properties');
    return props && typeof props === 'object' ? Object.keys(props) : [];
  }

  async function pin(item: CatalogItemDto | null): Promise<void> {
    if (!catalog) return;
    notice = null;
    try {
      await api.pin({
        server,
        kind: item ? item.kind : null,
        name: item ? item.key : '*',
        base_sha: catalog.lock_sha,
        unpin: false,
      });
      await load();
    } catch (e) {
      notice =
        e instanceof ApiFailure && e.status === 409
          ? 'mcp.lock.json changed on disk — reloaded; try again'
          : e instanceof Error
            ? e.message
            : String(e);
      if (e instanceof ApiFailure && e.status === 409) await load();
    }
  }

  const LOCK_LABEL: Record<string, string> = {
    pinned: 'pinned',
    mismatch: 'MISMATCH',
    new: 'new',
    unpinned: 'unpinned',
  };
</script>

<div class="flex h-full flex-col gap-2 p-4">
  <div class="flex items-center gap-3">
    <h1 class="text-lg font-semibold">Catalog · <Reveal text={server} /></h1>
    <span class="flex-1"></span>
    <button
      type="button"
      class="rounded border border-border px-3 py-1 text-sm"
      onclick={() => pin(null)}
      disabled={!catalog?.items.length}
    >
      Pin all
    </button>
  </div>
  {#if error}<p role="alert" class="text-sm text-rose-700">{error}</p>{/if}
  {#if notice}<p role="status" class="text-sm text-amber-700">{notice}</p>{/if}
  {#if catalog && catalog.items.length === 0}
    <p class="text-sm text-muted-foreground">
      Nothing recorded for this server yet: run it through aircurtain once.
    </p>
  {/if}
  {#if catalog?.items.length}
    <table class="w-full text-left text-sm">
      <thead class="text-xs text-muted-foreground">
        <tr>
          <th class="py-1">Kind</th>
          <th>Name</th>
          <th>Lock</th>
          <th>Policy</th>
          <th>Tokens</th>
          <th class="text-right">Actions</th>
        </tr>
      </thead>
      <tbody>
        {#each catalog.items as item (rowKey(item))}
          <tr class="border-t border-border align-top">
            <td class="py-1 text-xs text-muted-foreground">{item.kind}</td>
            <td class="font-mono"><Reveal text={item.key} /></td>
            <td>
              {#if item.lock.state === 'mismatch'}
                <button
                  type="button"
                  class="rounded bg-rose-100 px-1 text-xs font-semibold text-rose-900"
                  aria-expanded={open[rowKey(item)] ?? false}
                  onclick={() => (open[rowKey(item)] = !open[rowKey(item)])}
                >
                  {LOCK_LABEL[item.lock.state]}
                </button>
              {:else}
                <span class="text-xs">{LOCK_LABEL[item.lock.state]}</span>
              {/if}
            </td>
            <td class="text-xs">{item.policy}</td>
            <td class="text-xs">{item.token_estimate ?? '—'}</td>
            <td class="space-x-1 text-right whitespace-nowrap">
              {#if item.lock.state !== 'pinned'}
                <button type="button" class="text-xs text-primary" onclick={() => pin(item)}>
                  Pin
                </button>
              {/if}
              {#if item.kind === 'tool'}
                {#if item.policy !== 'allowed'}
                  <button
                    type="button"
                    class="text-xs text-primary"
                    onclick={() =>
                      (diffOps = {
                        ops: [{ op: 'allow_tool', server, tool: item.key }],
                        title: `Allow ${item.key}`,
                      })}
                  >
                    Allow
                  </button>
                {/if}
                {#if item.policy !== 'denied'}
                  <button
                    type="button"
                    class="text-xs text-primary"
                    onclick={() =>
                      (diffOps = {
                        ops: [{ op: 'deny_tool', server, tool: item.key }],
                        title: `Hide ${item.key}`,
                      })}
                  >
                    Hide
                  </button>
                {/if}
                <button type="button" class="text-xs text-primary" onclick={() => (lockFor = item)}>
                  Lock param
                </button>
              {/if}
            </td>
          </tr>
          {#if item.lock.state === 'mismatch' && open[rowKey(item)]}
            <tr>
              <td colspan="6" class="pb-2">
                <div
                  class="field-diff rounded border border-border p-2"
                  aria-label="Changed fields"
                >
                  {#each item.lock.fields_changed as name (name)}
                    <div class="mb-2">
                      <div class="text-xs font-semibold">{name}</div>
                      <div class="grid grid-cols-2 gap-2 font-mono text-xs">
                        <pre
                          class="rounded bg-rose-50 p-1 whitespace-pre-wrap dark:bg-rose-950"
                          aria-label={`pinned ${name}`}><Reveal
                            text={item.pinned_definition === null
                              ? '(pinned version not recorded)'
                              : text(field(item.pinned_definition, name))}
                          /></pre>
                        <pre
                          class="rounded bg-emerald-50 p-1 whitespace-pre-wrap dark:bg-emerald-950"
                          aria-label={`current ${name}`}><Reveal
                            text={text(field(item.definition, name))}
                          /></pre>
                      </div>
                    </div>
                  {/each}
                </div>
              </td>
            </tr>
          {/if}
        {/each}
      </tbody>
    </table>
  {/if}
</div>

{#if diffOps}
  <DiffModal
    {api}
    ops={diffOps.ops}
    title={diffOps.title}
    onclose={() => (diffOps = null)}
    onapplied={() => void load()}
  />
{/if}
{#if lockFor}
  <LockParamDialog
    {api}
    {server}
    tool={lockFor.key}
    params={paramsOf(lockFor)}
    onclose={() => (lockFor = null)}
    onapplied={() => void load()}
  />
{/if}
