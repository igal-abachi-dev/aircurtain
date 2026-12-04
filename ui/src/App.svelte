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

  const current = $derived($route);
  const sessionId = $derived(current.name === 'session' ? current.id : null);
  const selected = $derived(sessions.find(sessionId));

  onMount(() => {
    void sessions.load(api);
    const live = feed ?? (token ? new LiveFeed({ url: streamUrl(), token: () => token }) : null);
    if (!live) return;
    const offEvents = live.onEvent((event) => {
      sessions.apply(event);
      if (event.type === 'frame') frames.ingest(event.frame);
      if (event.type === 'dropped') dropped = live.dropped;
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
