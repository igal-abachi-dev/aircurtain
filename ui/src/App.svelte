<!-- The app shell: sessions sidebar, top bar (mode badge, hub status), main area. -->
<script lang="ts">
  import { onMount } from 'svelte';
  import {
    api as sharedApi,
    authProblem,
    type ApiClient,
    type FrameSearch,
  } from './lib/api/client';
  import { LiveFeed, streamUrl, type FeedStatus } from './lib/api/ws';
  import FilterBar from './lib/components/FilterBar.svelte';
  import FrameDetail from './lib/components/FrameDetail.svelte';
  import ModeBadge from './lib/components/ModeBadge.svelte';
  import SessionsSidebar from './lib/components/SessionsSidebar.svelte';
  import Timeline from './lib/components/Timeline.svelte';
  import { COMING, href, navigate, route } from './lib/router';
  import { FrameStore } from './lib/stores/frames.svelte';
  import Approvals from './routes/Approvals.svelte';
  import Bench from './routes/Bench.svelte';
  import Catalog from './routes/Catalog.svelte';
  import Policy from './routes/Policy.svelte';
  import { SessionList } from './lib/stores/sessions.svelte';

  interface Props {
    token: string | null;
    api?: ApiClient;
    /** A feed to use instead of connecting (tests). */
    feed?: LiveFeed | null;
  }

  let { token, api = sharedApi, feed = null }: Props = $props();

  const sessions = new SessionList();
  const frames = new FrameStore();
  let status = $state<FeedStatus>('closed');
  let dropped = $state(0);
  let filter = $state<FrameSearch>({});
  /** Lock alerts (a pinned catalog was contradicted), newest first; at most 5. */
  let alerts = $state<{ key: number; session_id: string; message: string }[]>([]);
  let alertSeq = 0;
  /** Pending holds (id → `server.tool`), for the header badge. */
  let holds = $state<Record<string, string>>({});
  /** "A call is waiting" toasts, newest first; at most 3. */
  let toasts = $state<{ key: number; hold_id: string; summary: string }[]>([]);
  let toastSeq = 0;
  let liveFeed = $state<LiveFeed | null>(null);
  const pendingCount = $derived(Object.keys(holds).length);

  const current = $derived($route);
  const sessionId = $derived(current.name === 'session' ? current.id : null);
  const selected = $derived(sessions.find(sessionId));

  onMount(() => {
    void sessions.load(api);
    void api
      .approvals()
      .then((list) => {
        const known: Record<string, string> = {};
        for (const item of list?.items ?? []) known[item.hold_id] = `${item.server}.${item.tool}`;
        holds = { ...known, ...holds };
      })
      .catch(() => {});
    const live = feed ?? (token ? new LiveFeed({ url: streamUrl(), token: () => token }) : null);
    if (!live) return;
    liveFeed = live;
    const offEvents = live.onEvent((event) => {
      if (event.type === 'hold_pending') {
        holds = { ...holds, [event.hold_id]: event.summary };
        toastSeq += 1;
        toasts = [
          { key: toastSeq, hold_id: event.hold_id, summary: event.summary },
          ...toasts,
        ].slice(0, 3);
      }
      if (event.type === 'hold_resolved') {
        const { [event.hold_id]: _, ...rest } = holds;
        holds = rest;
        toasts = toasts.filter((t) => t.hold_id !== event.hold_id);
      }
      sessions.apply(event);
      if (event.type === 'frame') frames.ingest(event.frame);
      if (event.type === 'dropped') dropped = live.dropped;
      if (event.type === 'lock_alert') {
        alertSeq += 1;
        alerts = [
          { key: alertSeq, session_id: event.session_id, message: event.message },
          ...alerts,
        ].slice(0, 5);
      }
    });
    const offStatus = live.status.subscribe((s) => (status = s));
    live.start();
    return () => {
      offEvents();
      offStatus();
      live.stop();
    };
  });

  $effect(() => {
    const search: FrameSearch = { ...filter };
    if (sessionId) search.session = sessionId;
    void frames.reset(api, search);
  });

  function setFilter(params: FrameSearch): void {
    if (JSON.stringify(params) !== JSON.stringify(filter)) filter = params;
  }

  const STATUS_TEXT: Record<FeedStatus, string> = {
    connecting: 'connecting…',
    live: 'live',
    reconnecting: 'reconnecting…',
    unauthorized: 'token rejected',
    closed: 'offline',
  };
</script>

<div class="flex h-screen flex-col bg-background text-foreground">
  <header class="flex items-center gap-3 border-b border-border px-4 py-2">
    <a href={href({ name: 'home' })} class="font-semibold">
      aircurtain <span class="font-normal text-muted-foreground">· RPC Optics</span>
    </a>
    {#if selected}<ModeBadge mode={selected.policy_mode} />{/if}
    <nav class="flex gap-3 text-sm">
      <a href={href({ name: 'policy' })} class="text-primary">Policy</a>
      <a href={href({ name: 'bench' })} class="text-primary">Bench</a>
      <a href={href({ name: 'approvals' })} class="text-primary">
        Approvals{#if pendingCount > 0}<span
            class="ml-1 rounded-full bg-amber-500 px-1.5 text-xs font-semibold text-white"
            aria-label="{pendingCount} pending approvals"
          >
            {pendingCount}
          </span>{/if}
      </a>
      {#if selected?.name}
        <a href={href({ name: 'catalog', server: selected.name })} class="text-primary">Catalog</a>
      {/if}
    </nav>
    <span class="flex-1"></span>
    <span class="hub-status flex items-center gap-1 text-xs text-muted-foreground" role="status">
      <span
        class="inline-block h-2 w-2 rounded-full {status === 'live'
          ? 'bg-emerald-500'
          : 'bg-amber-500'}"
      ></span>
      hub {STATUS_TEXT[status]}
    </span>
  </header>
  {#if $authProblem || !token}
    <div
      class="bg-amber-100 px-4 py-1 text-sm text-amber-900 dark:bg-amber-900/60 dark:text-amber-100"
      role="alert"
    >
      {$authProblem ?? 'No API token: open the UI from the URL the terminal printed.'}
    </div>
  {/if}
  {#if toasts.length}
    <section
      class="fixed right-4 bottom-4 z-50 flex flex-col gap-2"
      aria-label="Approval requests"
      aria-live="polite"
    >
      {#each toasts as toast (toast.key)}
        <div
          class="flex items-center gap-2 rounded border border-amber-300 bg-amber-50 px-3 py-2 text-sm text-amber-900 shadow dark:border-amber-700 dark:bg-amber-950 dark:text-amber-100"
        >
          <span>Waiting for approval: <code>{toast.summary}</code></span>
          <a class="underline" href={href({ name: 'approvals' })}>Review</a>
          <button
            type="button"
            class="text-xs opacity-70 hover:opacity-100"
            aria-label="Dismiss"
            onclick={() => (toasts = toasts.filter((t) => t.key !== toast.key))}
          >
            ✕
          </button>
        </div>
      {/each}
    </section>
  {/if}
  {#if alerts.length}
    <section
      class="border-b border-red-300 bg-red-50 px-4 py-1 text-sm text-red-900 dark:border-red-800 dark:bg-red-950/70 dark:text-red-100"
      role="alert"
      aria-label="Lock alerts"
    >
      {#each alerts as alert (alert.key)}
        <div class="flex items-center gap-2 py-0.5">
          <span class="font-semibold">Lock alert</span>
          <a class="underline" href={href({ name: 'session', id: alert.session_id })}>
            {sessions.find(alert.session_id)?.name ?? alert.session_id}
          </a>
          <span class="min-w-0 flex-1 truncate" title={alert.message}>{alert.message}</span>
          <button
            type="button"
            class="text-xs opacity-70 hover:opacity-100"
            aria-label="Dismiss"
            onclick={() => (alerts = alerts.filter((a) => a.key !== alert.key))}
          >
            ✕
          </button>
        </div>
      {/each}
    </section>
  {/if}
  <div class="flex min-h-0 flex-1">
    <aside class="w-72 shrink-0 border-r border-border">
      <SessionsSidebar sessions={sessions.sessions} selected={sessionId} {dropped} />
    </aside>
    <main class="flex min-w-0 flex-1 flex-col">
      {#if current.name === 'frame'}
        <div class="px-4 pt-2 text-xs">
          <a
            href="#/"
            onclick={(e) => {
              e.preventDefault();
              history.back();
            }}
            class="text-primary"
          >
            ← back
          </a>
        </div>
        <div class="min-h-0 flex-1">
          <FrameDetail id={current.id} {api} sessionOf={(id) => sessions.find(id)} />
        </div>
      {:else if current.name === 'catalog'}
        <div class="min-h-0 flex-1 overflow-auto"><Catalog {api} server={current.server} /></div>
      {:else if current.name === 'policy'}
        <div class="min-h-0 flex-1"><Policy {api} /></div>
      {:else if current.name === 'approvals'}
        <div class="min-h-0 flex-1 overflow-auto"><Approvals {api} feed={liveFeed} /></div>
      {:else if current.name === 'bench'}
        <div class="min-h-0 flex-1"><Bench {api} /></div>
      {:else if COMING[current.name]}
        <p class="p-6 text-muted-foreground">Coming in {COMING[current.name]}.</p>
      {:else if current.name === 'not_found'}
        <p class="p-6 text-muted-foreground">Nothing at <code>#/{current.path}</code>.</p>
      {:else}
        <FilterBar onchange={setFilter} />
        <div class="min-h-0 flex-1">
          <Timeline store={frames} {api} onselect={(id) => navigate({ name: 'frame', id })} />
        </div>
      {/if}
    </main>
  </div>
</div>
