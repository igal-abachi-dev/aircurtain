<!-- Sessions (plan §12.1 #1): live and finished, newest first. -->
<script lang="ts">
  import type { SessionDto } from '../api/types';
  import { href } from '../router';
  import ModeBadge from './ModeBadge.svelte';
  import Reveal from './Reveal.svelte';

  interface Props {
    sessions: SessionDto[];
    selected?: string | null;
    /** Telemetry events the live feed lost. */
    dropped?: number;
  }

  let { sessions, selected = null, dropped = 0 }: Props = $props();

  function transport(session: SessionDto): string {
    return `${session.down_transport ?? '?'} → ${session.up_transport ?? '?'}`;
  }

  function version(session: SessionDto): string {
    return [session.era, session.protocol_version].filter(Boolean).join(' ') || 'not initialized';
  }
</script>

<nav aria-label="Sessions" class="flex h-full flex-col">
  <h2 class="px-3 pt-3 pb-2 text-xs font-semibold tracking-wide text-muted-foreground uppercase">
    Sessions
  </h2>
  {#if sessions.length === 0}
    <p class="px-3 text-sm text-muted-foreground">
      No sessions yet. Start one with <code class="font-mono">ac wrap</code>.
    </p>
  {/if}
  <ul class="min-h-0 flex-1 overflow-y-auto">
    {#each sessions as session (session.id)}
      <li>
        <a
          href={href({ name: 'session', id: session.id })}
          aria-current={selected === session.id ? 'page' : undefined}
          data-session={session.id}
          class="block border-l-2 px-3 py-2 hover:bg-accent {selected ===
          session.id
            ? 'border-primary bg-accent'
            : 'border-transparent'}"
        >
          <div class="flex items-center gap-2">
            <span
              class="live-dot inline-block h-2 w-2 shrink-0 rounded-full {session.live
                ? 'bg-emerald-500'
                : 'bg-slate-400'}"
              aria-label={session.live ? 'live' : 'ended'}
              title={session.live ? 'live' : 'ended'}
            ></span>
            <span class="min-w-0 flex-1 truncate text-sm font-medium"
              ><Reveal text={session.name ?? session.id} /></span
            >
            <ModeBadge mode={session.policy_mode} />
          </div>
          <div class="mt-0.5 truncate pl-4 text-xs text-muted-foreground">
            {transport(session)} · {version(session)}{session.pid !== null
              ? ` · pid ${session.pid}`
              : ''}
          </div>
        </a>
      </li>
    {/each}
  </ul>
  <footer class="border-t border-slate-200 px-3 py-2 text-xs text-muted-foreground dark:border-slate-800">
    Dropped telemetry: <span class="dropped-count font-mono">{dropped}</span>
  </footer>
</nav>
