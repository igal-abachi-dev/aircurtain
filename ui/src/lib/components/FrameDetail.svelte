<!-- Frame detail (plan §12.1 #3): Request · Response · Diff · Findings · Raw · Headers. -->
<script lang="ts">
  import { Tabs } from 'bits-ui';
  import { untrack } from 'svelte';
  import { api as sharedApi, type ApiClient } from '../api/client';
  import type { FrameDetailDto, ReplayTarget, SessionDto } from '../api/types';
  import { cliCommand } from '../cli';
  import { diffEntries, parseBody } from '../diff';
  import { formatLatency, formatTime } from '../timeline';
  import JsonView from './JsonView.svelte';
  import AddToBench from './AddToBench.svelte';
  import MockButton from './MockButton.svelte';
  import ReplayEditor from './ReplayEditor.svelte';
  import Reveal from './Reveal.svelte';
  import StatusBadge from './StatusBadge.svelte';

  type Tab = 'request' | 'response' | 'diff' | 'findings' | 'raw' | 'headers';

  interface Props {
    id: number;
    api?: ApiClient;
    /** Looks up the frame's session (for the replay target). */
    sessionOf?: (id: string) => SessionDto | null;
    initialTab?: Tab;
    clipboard?: Pick<Clipboard, 'writeText'>;
  }

  let {
    id,
    api = sharedApi,
    sessionOf = () => null,
    initialTab = 'request',
    clipboard = typeof navigator === 'undefined' ? undefined : navigator.clipboard,
  }: Props = $props();

  const TABS: { id: Tab; label: string }[] = [
    { id: 'request', label: 'Request' },
    { id: 'response', label: 'Response' },
    { id: 'diff', label: 'Diff' },
    { id: 'findings', label: 'Findings' },
    { id: 'raw', label: 'Raw' },
    { id: 'headers', label: 'Headers' },
  ];

  let tab = $state<string>(untrack(() => initialTab));
  let detail = $state<FrameDetailDto | null>(null);
  let pair = $state<FrameDetailDto | null>(null);
  let error = $state<string | null>(null);
  let editing = $state(false);
  let target = $state<ReplayTarget>('live');
  let copied = $state<string | null>(null);

  $effect(() => {
    const frameId = id;
    void load(frameId);
  });

  async function load(frameId: number): Promise<void> {
    detail = null;
    pair = null;
    error = null;
    try {
      const loaded = await api.frame(frameId);
      if (frameId !== id) return;
      detail = loaded;
      if (loaded.frame.pair_id !== null) pair = await api.frame(loaded.frame.pair_id);
    } catch (e) {
      error = e instanceof Error ? e.message : String(e);
    }
  }

  const isRequest = $derived(detail?.frame.kind === 'request');
  const request = $derived(isRequest ? detail : pair);
  const response = $derived(isRequest ? pair : detail);
  const session = $derived(detail ? sessionOf(detail.frame.session_id) : null);
  const changes = $derived(
    detail && detail.final !== null
      ? diffEntries(detail.body ?? parseBody(detail.raw), parseBody(detail.final))
      : [],
  );

  function body(d: FrameDetailDto | null): unknown {
    return d ? (d.body ?? parseBody(d.raw)) : undefined;
  }

  function show(value: unknown): string {
    return value === undefined ? '∅' : (JSON.stringify(value) ?? String(value));
  }

  async function copyCli(): Promise<void> {
    if (!request) return;
    const text = cliCommand(request.frame.id, target);
    await clipboard?.writeText(text);
    copied = text;
  }
</script>

{#if error}
  <p class="p-4 text-rose-600" role="alert">{error}</p>
{:else if !detail}
  <p class="p-4 text-muted-foreground">Loading frame {id}…</p>
{:else}
  <article class="flex h-full min-h-0 flex-col">
    <header class="flex flex-wrap items-center gap-3 border-b border-border px-4 py-2">
      <h2 class="font-mono text-sm font-semibold">
        <Reveal text={detail.frame.method ?? detail.frame.kind} />
        {#if detail.frame.name}<span class="text-muted-foreground">
            · <Reveal text={detail.frame.name} />
          </span>{/if}
      </h2>
      <StatusBadge status={detail.frame.status} />
      <span class="text-xs text-muted-foreground">
        #{detail.frame.id} · {formatTime(detail.frame.ts_us)} · {detail.frame.origin}
        {#if response?.frame.latency_us}· {formatLatency(response.frame.latency_us)}{/if}
      </span>
      <span class="flex-1"></span>
      {#if request}
        <button
          type="button"
          class="rounded border border-input px-2 py-0.5 text-xs"
          onclick={() => (editing = !editing)}
        >
          {editing ? 'Close editor' : 'Edit & Replay'}
        </button>
        <button
          type="button"
          class="rounded border border-input px-2 py-0.5 text-xs"
          onclick={copyCli}
        >
          Copy as CLI
        </button>
        {#if copied}<span class="text-xs text-emerald-600" role="status">
            copied <code>{copied}</code>
          </span>{/if}
        {#if request.frame.method === 'tools/call'}
          <AddToBench {api} frameId={request.frame.id} {clipboard} />
        {/if}
        {#if response}
          <MockButton
            {api}
            session={request.frame.session_id}
            request={body(request)}
            response={body(response)}
            live={session?.live ?? true}
          />
        {/if}
      {/if}
    </header>

    {#if editing && request}
      <div class="border-b border-border p-4">
        <ReplayEditor
          request={body(request)}
          frameId={request.frame.id}
          {session}
          original={body(response)}
          {api}
          bind:target
        />
      </div>
    {/if}

    <Tabs.Root bind:value={tab} class="flex min-h-0 flex-1 flex-col">
      <Tabs.List class="flex gap-1 border-b border-border px-4">
        {#each TABS as t (t.id)}
          <Tabs.Trigger
            value={t.id}
            class="border-b-2 border-transparent px-2 py-1.5 text-sm data-[state=active]:border-primary data-[state=active]:font-semibold"
          >
            {t.label}{t.id === 'findings' && detail.findings.length
              ? ` (${detail.findings.length})`
              : ''}
          </Tabs.Trigger>
        {/each}
      </Tabs.List>
      <div class="min-h-0 flex-1 overflow-auto p-4">
        <Tabs.Content value="request">
          {#if request}<JsonView value={body(request)} />{:else}<p class="text-muted-foreground">
              No request recorded for this frame.
            </p>{/if}
        </Tabs.Content>
        <Tabs.Content value="response">
          {#if response}<JsonView value={body(response)} />{:else}<p class="text-muted-foreground">
              No response yet.
            </p>{/if}
        </Tabs.Content>
        <Tabs.Content value="diff">
          {#if detail.final === null}
            <p class="text-muted-foreground">Forwarded unchanged.</p>
          {:else if changes.length === 0}
            <p class="text-muted-foreground">
              The bytes differ but the JSON is equal (formatting only), or a payload isn't JSON.
            </p>
            <pre class="mt-2 font-mono text-xs whitespace-pre-wrap"><Reveal
                text={detail.final}
              /></pre>
          {:else}
            <table class="diff w-full font-mono text-xs">
              <thead class="text-left text-muted-foreground">
                <tr><th class="pr-3">path</th><th class="pr-3">received</th><th>forwarded</th></tr>
              </thead>
              <tbody>
                {#each changes as change (change.path)}
                  <tr class="align-top" data-kind={change.kind}>
                    <td class="pr-3"><Reveal text={change.path} /></td>
                    <td class="pr-3 text-rose-700 dark:text-rose-300">
                      <Reveal text={change.kind === 'added' ? '' : show(change.before)} />
                    </td>
                    <td class="text-emerald-700 dark:text-emerald-300">
                      <Reveal text={change.kind === 'removed' ? '' : show(change.after)} />
                    </td>
                  </tr>
                {/each}
              </tbody>
            </table>
          {/if}
        </Tabs.Content>
        <Tabs.Content value="findings">
          {#if detail.findings.length === 0}
            <p class="text-muted-foreground">No findings.</p>
          {:else}
            <table class="w-full text-xs">
              <thead class="text-left text-muted-foreground">
                <tr><th>rule</th><th>layer</th><th>severity</th><th>action</th><th>message</th></tr>
              </thead>
              <tbody>
                {#each detail.findings as finding (finding.id)}
                  <tr class="align-top">
                    <td class="pr-2 font-mono"><Reveal text={finding.rule} /></td>
                    <td class="pr-2">{finding.layer}</td>
                    <td class="pr-2">{finding.severity}</td>
                    <td class="pr-2">{finding.action}</td>
                    <td><Reveal text={finding.message} /></td>
                  </tr>
                {/each}
              </tbody>
            </table>
          {/if}
        </Tabs.Content>
        <Tabs.Content value="raw">
          <h3 class="text-xs font-semibold text-muted-foreground uppercase">Received</h3>
          <pre class="font-mono text-xs whitespace-pre-wrap"><Reveal text={detail.raw} /></pre>
          {#if detail.final !== null}
            <h3 class="mt-3 text-xs font-semibold text-muted-foreground uppercase">Forwarded</h3>
            <pre class="font-mono text-xs whitespace-pre-wrap"><Reveal text={detail.final} /></pre>
          {/if}
        </Tabs.Content>
        <Tabs.Content value="headers">
          <p class="text-muted-foreground">
            HTTP headers aren't recorded in the trace yet; stdio frames have none.
          </p>
        </Tabs.Content>
      </div>
    </Tabs.Root>
  </article>
{/if}
