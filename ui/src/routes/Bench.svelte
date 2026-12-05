<!-- #/bench (plan §12.1 #7, §12.2): stored bench runs. For a run, a per-case grid of
     trials (k per row, ✓/✗), pass@1 / pass@k / pass^k, a p50/p95/p99 latency chart
     (inline SVG), and a comparison against another run. -->
<script lang="ts">
  import type { ApiClient, BenchRunDetailDto, BenchRunDto } from '../lib/api/client';
  import { caseStats, compareStats, millis, ratio, type CaseStats } from '../lib/bench';

  interface Props {
    api: ApiClient;
  }

  let { api }: Props = $props();

  let runs = $state<BenchRunDto[] | null>(null);
  let selected = $state<string | null>(null);
  let run = $state<BenchRunDetailDto | null>(null);
  let againstId = $state<string>('');
  let against = $state<BenchRunDetailDto | null>(null);
  let error = $state<string | null>(null);

  function message(e: unknown): string {
    return e instanceof Error ? e.message : String(e);
  }

  async function loadRuns(): Promise<void> {
    try {
      runs = await api.benchRuns();
      if (selected === null && runs.length > 0) selected = runs[0]?.id ?? null;
    } catch (e) {
      error = message(e);
    }
  }

  $effect(() => {
    void loadRuns();
  });

  $effect(() => {
    const id = selected;
    run = null;
    if (id === null) return;
    api
      .benchRun(id)
      .then((loaded) => {
        if (selected === id) run = loaded;
      })
      .catch((e: unknown) => (error = message(e)));
  });

  $effect(() => {
    const id = againstId;
    against = null;
    if (!id) return;
    api
      .benchRun(id)
      .then((loaded) => {
        if (againstId === id) against = loaded;
      })
      .catch((e: unknown) => (error = message(e)));
  });

  const k = $derived(Math.max(1, run?.k ?? 1));
  const stats = $derived(run ? caseStats(run.trials, k) : []);
  const deltas = $derived(run && against ? compareStats(caseStats(against.trials, k), stats) : []);

  function when(us: number): string {
    return new Date(us / 1000).toLocaleString();
  }

  function label(r: BenchRunDto): string {
    return `${r.kind} · ${r.suite} · ${when(r.started_at)}`;
  }

  function outcome(value: unknown): string {
    return typeof value === 'string' ? value : JSON.stringify(value);
  }

  // The latency chart: one group of three bars per case, scaled to the largest p99.
  const BAR = 8;
  const GROUP = BAR * 3 + 10;
  const LABEL = 120;
  const WIDTH = 420;
  const scale = $derived(Math.max(1, ...stats.map((s) => s.p99 ?? s.p95 ?? s.p50 ?? 0)));
  const bars: { key: 'p50' | 'p95' | 'p99'; color: string }[] = [
    { key: 'p50', color: '#60a5fa' },
    { key: 'p95', color: '#f59e0b' },
    { key: 'p99', color: '#ef4444' },
  ];
  function barWidth(s: CaseStats, key: 'p50' | 'p95' | 'p99'): number {
    const value = s[key];
    return value === null ? 0 : Math.max(1, (value / scale) * (WIDTH - LABEL - 60));
  }
</script>

<div class="flex h-full min-h-0">
  <nav class="w-72 shrink-0 overflow-auto border-r border-border p-2" aria-label="Bench runs">
    <h2 class="px-2 py-1 text-sm font-semibold">Bench runs</h2>
    {#if runs === null && !error}
      <p class="px-2 text-sm text-muted-foreground">Loading…</p>
    {:else if runs && runs.length === 0}
      <p class="px-2 text-sm text-muted-foreground">
        No runs yet: <code>aircurtain bench chaos -f bench.yaml</code>
      </p>
    {:else if runs}
      <ul>
        {#each runs as r (r.id)}
          <li>
            <button
              type="button"
              class="w-full rounded px-2 py-1 text-left text-xs hover:bg-muted"
              class:bg-muted={selected === r.id}
              aria-current={selected === r.id ? 'true' : undefined}
              onclick={() => (selected = r.id)}
            >
              <span class="font-mono">{r.id.slice(-8)}</span>
              <span class="block text-muted-foreground">{label(r)}</span>
            </button>
          </li>
        {/each}
      </ul>
    {/if}
  </nav>

  <section class="min-w-0 flex-1 overflow-auto p-4">
    {#if error}<p class="text-rose-600" role="alert">{error}</p>{/if}
    {#if run}
      <header class="mb-4 flex flex-wrap items-baseline gap-3">
        <h2 class="text-lg font-semibold">{run.kind} run <code>{run.id}</code></h2>
        <span class="text-sm text-muted-foreground">
          {run.suite} · seed {run.seed} · n={run.n} · k={run.k} · {when(run.started_at)}
        </span>
      </header>

      <h3 class="mb-1 text-sm font-semibold">Trials</h3>
      <div class="mb-6 space-y-1" role="table" aria-label="Trials per case">
        {#each stats as s (s.id)}
          <div class="flex items-start gap-3" role="row">
            <span class="w-40 shrink-0 truncate font-mono text-sm" role="rowheader">{s.id}</span>
            <div
              class="grid gap-0.5"
              style="grid-template-columns: repeat({k}, 1.5rem)"
              role="cell"
            >
              {#each s.trials as t (t.attempt)}
                <span
                  class="flex h-6 items-center justify-center rounded text-xs {t.passed
                    ? 'bg-emerald-100 text-emerald-700'
                    : 'bg-rose-100 text-rose-700'}"
                  data-trial={t.passed ? 'pass' : 'fail'}
                  aria-label="{s.id} attempt {t.attempt}: {t.passed ? 'passed' : 'failed'}"
                  title="#{t.attempt} {outcome(t.outcome)}{t.latency_ms !== null
                    ? ` · ${millis(t.latency_ms)}`
                    : ''}{t.failure ? ` · ${t.failure}` : ''}"
                >
                  {t.passed ? '✓' : '✗'}
                </span>
              {/each}
            </div>
          </div>
        {/each}
      </div>

      <h3 class="mb-1 text-sm font-semibold">pass@k vs pass^k</h3>
      <table class="mb-6 text-left text-sm" aria-label="Scores">
        <thead class="text-xs text-muted-foreground">
          <tr>
            <th class="pr-4">Case</th>
            <th class="pr-4">Passed</th>
            <th class="pr-4">pass@1</th>
            <th class="pr-4">pass@{k}</th>
            <th class="pr-4">pass^{k}</th>
          </tr>
        </thead>
        <tbody>
          {#each stats as s (s.id)}
            <tr>
              <td class="pr-4 font-mono">{s.id}</td>
              <td class="pr-4">{s.c}/{s.n}</td>
              <td class="pr-4">{ratio(s.passAt1)}</td>
              <td class="pr-4">{ratio(s.passAtK)}</td>
              <td class="pr-4" class:text-rose-600={s.passHatK < 1}>{ratio(s.passHatK)}</td>
            </tr>
          {/each}
        </tbody>
      </table>

      <h3 class="mb-1 text-sm font-semibold">Latency</h3>
      <svg
        class="mb-6"
        width={WIDTH}
        height={Math.max(1, stats.length) * GROUP + 20}
        role="img"
        aria-label="p50, p95 and p99 latency per case"
      >
        {#each stats as s, i (s.id)}
          <text x="0" y={i * GROUP + BAR * 2} font-size="11" class="fill-current">{s.id}</text>
          {#each bars as bar, j (bar.key)}
            <rect
              x={LABEL}
              y={i * GROUP + j * BAR}
              width={barWidth(s, bar.key)}
              height={BAR - 1}
              fill={bar.color}
              data-bar="{s.id}:{bar.key}"
            >
              <title>{s.id} {bar.key}: {millis(s[bar.key])}</title>
            </rect>
          {/each}
          <text
            x={LABEL + barWidth(s, 'p99') + 4}
            y={i * GROUP + BAR * 2}
            font-size="10"
            class="fill-current"
          >
            {millis(s.p95)}
          </text>
        {/each}
        {#each bars as bar, j (bar.key)}
          <rect
            x={LABEL + j * 60}
            y={stats.length * GROUP + 6}
            width="8"
            height="8"
            fill={bar.color}
          />
          <text
            x={LABEL + j * 60 + 12}
            y={stats.length * GROUP + 14}
            font-size="10"
            class="fill-current"
          >
            {bar.key}
          </text>
        {/each}
      </svg>

      <h3 class="mb-1 text-sm font-semibold">Compare</h3>
      <label class="mb-2 flex items-center gap-2 text-sm">
        Against
        <select
          class="rounded border border-input bg-background px-1 py-0.5"
          aria-label="Compare against run"
          bind:value={againstId}
        >
          <option value="">(none)</option>
          {#each (runs ?? []).filter((r) => r.id !== run?.id) as r (r.id)}
            <option value={r.id}>{r.id.slice(-8)} · {label(r)}</option>
          {/each}
        </select>
      </label>
      {#if against}
        <table class="text-left text-sm" aria-label="Comparison">
          <thead class="text-xs text-muted-foreground">
            <tr>
              <th class="pr-4">Case</th>
              <th class="pr-4">pass^{k} before</th>
              <th class="pr-4">pass^{k} now</th>
              <th class="pr-4">p95 before</th>
              <th class="pr-4">p95 now</th>
              <th></th>
            </tr>
          </thead>
          <tbody>
            {#each deltas as d (d.id)}
              <tr class:text-rose-600={d.regressed}>
                <td class="pr-4 font-mono">{d.id}</td>
                <td class="pr-4">{ratio(d.a?.passHatK)}</td>
                <td class="pr-4">{ratio(d.b?.passHatK)}</td>
                <td class="pr-4">{millis(d.a?.p95)}</td>
                <td class="pr-4">{millis(d.b?.p95)}</td>
                <td>
                  {d.regressed ? 'regressed' : d.b === null ? 'removed' : d.a === null ? 'new' : ''}
                </td>
              </tr>
            {/each}
          </tbody>
        </table>
      {/if}
    {:else if selected && !error}
      <p class="text-sm text-muted-foreground">Loading run…</p>
    {/if}
  </section>
</div>
