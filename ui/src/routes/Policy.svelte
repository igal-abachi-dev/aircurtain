<!-- #/policy (plan §12.1 #5): the policy in force, reload errors, tools waiting for a
     decision, and the effective rule for one call (explain). -->
<script lang="ts">
  import { ApiFailure, type ApiClient } from '../lib/api/client';
  import type { CatalogDto, ExplainResponseDto, PolicyDto, PolicyOp } from '../lib/api/types';
  import DiffModal from '../lib/components/DiffModal.svelte';
  import Reveal from '../lib/components/Reveal.svelte';
  import { href } from '../lib/router';

  interface Props {
    api: ApiClient;
  }

  let { api }: Props = $props();

  let policy = $state<PolicyDto | null>(null);
  let catalogs = $state<Record<string, CatalogDto>>({});
  let error = $state<string | null>(null);
  let diffOps = $state<{ ops: PolicyOp[]; title: string } | null>(null);

  let explainServer = $state('');
  let explainTool = $state('');
  let explainArgs = $state('{}');
  let explanation = $state<ExplainResponseDto | null>(null);
  let explainError = $state<string | null>(null);

  async function load(): Promise<void> {
    error = null;
    try {
      policy = await api.policy();
      const loaded: Record<string, CatalogDto> = {};
      for (const server of policy.servers) {
        try {
          loaded[server.name] = await api.catalog(server.name);
        } catch {
          // No recorded catalog yet: nothing pending.
        }
      }
      catalogs = loaded;
      if (!explainServer && policy.servers[0]) explainServer = policy.servers[0].name;
    } catch (e) {
      error = e instanceof Error ? e.message : String(e);
    }
  }

  $effect(() => {
    void load();
  });

  function pending(server: string): string[] {
    return (catalogs[server]?.items ?? [])
      .filter((i) => i.kind === 'tool' && i.policy === 'hidden')
      .map((i) => i.key);
  }

  async function pinAll(server: string): Promise<void> {
    try {
      await api.pin({
        server,
        kind: null,
        name: '*',
        base_sha: catalogs[server]?.lock_sha ?? null,
        unpin: false,
      });
      await load();
    } catch (e) {
      error =
        e instanceof ApiFailure && e.status === 409
          ? 'mcp.lock.json changed on disk — reloaded; try again'
          : e instanceof Error
            ? e.message
            : String(e);
      await load();
    }
  }

  async function explain(event: SubmitEvent): Promise<void> {
    event.preventDefault();
    explainError = null;
    explanation = null;
    let args: unknown;
    try {
      args = JSON.parse(explainArgs || '{}');
    } catch {
      explainError = 'The sample arguments are not valid JSON.';
      return;
    }
    try {
      explanation = await api.explain({ server: explainServer, tool: explainTool, args });
    } catch (e) {
      explainError = e instanceof Error ? e.message : String(e);
    }
  }

  const OUTCOME: Record<string, string> = {
    forwarded: 'forwarded to the server',
    answered: 'denied',
    dropped: 'dropped',
    held: 'held for approval',
  };
</script>

<div class="flex h-full flex-col gap-4 overflow-auto p-4">
  <h1 class="text-lg font-semibold">Policy</h1>
  {#if error}<p role="alert" class="text-sm text-rose-700">{error}</p>{/if}
  {#if policy}
    <p class="text-sm">
      Mode <strong>{policy.mode}</strong>{#if policy.path}
        · <code>{policy.path}</code>{:else}
        · no policy file (dev mode){/if}
    </p>
    {#if policy.errors.length}
      <section
        role="alert"
        aria-label="Reload errors"
        class="rounded border border-rose-300 bg-rose-50 p-2 text-sm text-rose-900 dark:bg-rose-950 dark:text-rose-100"
      >
        <p class="font-semibold">
          The last edit of the policy file doesn't load; the previous policy stays in force.
        </p>
        <ul class="font-mono text-xs">
          {#each policy.errors as d, i (i)}
            <li>{d.file}:{d.line}:{d.column}: {d.rule ? `[rule ${d.rule}] ` : ''}{d.message}</li>
          {/each}
        </ul>
      </section>
    {/if}
    {#each policy.servers as server (server.name)}
      <section class="rounded border border-border p-2">
        <h2 class="font-semibold">
          <a class="text-primary" href={href({ name: 'catalog', server: server.name })}>
            <Reveal text={server.name} />
          </a>
          {#if server.allows_everything}
            <span class="ml-2 rounded bg-amber-100 px-1 text-xs text-amber-900">
              allows every tool (AC-P001)
            </span>
          {/if}
        </h2>
        <p class="text-xs text-muted-foreground">
          Rules: {server.tool_rules.length ? server.tool_rules.join(', ') : 'none'}
        </p>
        {#if pending(server.name).length}
          <div class="mt-1 flex items-center gap-2 text-sm" role="status">
            <span>{pending(server.name).length} new tools pending</span>
            <button
              type="button"
              class="text-xs text-primary"
              onclick={() =>
                (diffOps = {
                  ops: pending(server.name).map((tool) => ({
                    op: 'allow_tool' as const,
                    server: server.name,
                    tool,
                  })),
                  title: `Allow ${pending(server.name).length} tools of ${server.name}`,
                })}
            >
              Allow
            </button>
            <button type="button" class="text-xs text-primary" onclick={() => pinAll(server.name)}>
              Pin
            </button>
          </div>
        {/if}
      </section>
    {/each}
  {/if}

  <section class="rounded border border-border p-2">
    <h2 class="font-semibold">Effective rule for a call</h2>
    <form class="mt-2 flex flex-wrap items-end gap-2 text-sm" onsubmit={explain}>
      <label class="flex flex-col">
        Server
        <input
          class="rounded border border-border bg-background px-2 py-1"
          bind:value={explainServer}
        />
      </label>
      <label class="flex flex-col">
        Tool
        <input
          class="rounded border border-border bg-background px-2 py-1"
          bind:value={explainTool}
        />
      </label>
      <label class="flex min-w-64 flex-1 flex-col">
        Sample arguments (JSON)
        <input
          class="rounded border border-border bg-background px-2 py-1 font-mono"
          bind:value={explainArgs}
        />
      </label>
      <button type="submit" class="rounded bg-primary px-3 py-1 text-primary-foreground">
        Explain
      </button>
    </form>
    {#if explainError}<p role="alert" class="mt-2 text-sm text-rose-700">{explainError}</p>{/if}
    {#if explanation}
      <table class="mt-2 w-full text-left text-xs" aria-label="Explain steps">
        <thead class="text-muted-foreground">
          <tr><th>Stage</th><th>Interceptor</th><th>Verdict</th><th>Rule</th><th>Message</th></tr>
        </thead>
        <tbody>
          {#each explanation.steps as step, i (i)}
            <tr class="border-t border-border">
              <td>{step.stage}</td>
              <td class="font-mono">{step.interceptor}</td>
              <td>{step.verdict}</td>
              <td class="font-mono">{step.rule ?? ''}</td>
              <td><Reveal text={step.message ?? ''} /></td>
            </tr>
          {/each}
        </tbody>
      </table>
      <p class="mt-1 text-sm">
        Result: <strong>{OUTCOME[explanation.final.outcome] ?? explanation.final.outcome}</strong>
      </p>
    {/if}
  </section>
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
