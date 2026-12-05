import { fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { describe, expect, it, vi } from 'vitest';
import { ApiClient, type BenchRunDetailDto, type BenchTrialDto } from '../lib/api/client';
import { caseStats, compareStats, passAtK, passHatK, percentile } from '../lib/bench';
import AddToBench from '../lib/components/AddToBench.svelte';
import Bench from './Bench.svelte';

function trial(case_id: string, attempt: number, passed: boolean, latency_ms = 10): BenchTrialDto {
  return {
    case_id,
    attempt,
    passed,
    outcome: passed ? 'ok' : 'crash',
    latency_ms,
    faults: [],
    failure: passed ? null : 'no_error: the MCP server exited',
    frame_ids: [],
  };
}

function run(id: string, started_at: number, trials: BenchTrialDto[]): BenchRunDetailDto {
  return {
    id,
    suite: 'bench.yaml',
    kind: 'chaos',
    git_sha: null,
    seed: 42,
    n: 4,
    k: 2,
    config: {},
    summary: {},
    started_at,
    ended_at: started_at + 1,
    trials,
  };
}

// The newest run: echo fails twice of four, add always passes; the older run passed all.
const NEW = run('01JNEW0000000000000NEWRUN', 2_000_000_000_000_000, [
  ...[true, false, true, false].map((p, i) => trial('echo', i, p, 10 + i)),
  ...[0, 1, 2, 3].map((i) => trial('add', i, true, 100 + i)),
]);
const OLD = run('01JOLD0000000000000OLDRUN', 1_000_000_000_000_000, [
  ...[0, 1, 2, 3].map((i) => trial('echo', i, true, 10)),
  ...[0, 1, 2, 3].map((i) => trial('add', i, true, 100)),
]);

function fakeApi(handlers: Record<string, (body?: unknown) => unknown>) {
  const fetcher = vi.fn(async (url: string, init: RequestInit) => {
    const path = url.split('?')[0] ?? url;
    const handler = handlers[`${init.method} ${path}`];
    if (!handler)
      return new Response(JSON.stringify({ error: 'nope', code: 'not_found' }), { status: 404 });
    const body = init.body ? JSON.parse(String(init.body)) : undefined;
    return new Response(JSON.stringify(handler(body)), { status: 200 });
  });
  return { api: new ApiClient(() => 't', fetcher as unknown as typeof fetch), fetcher };
}

describe('Bench', () => {
  it('bench_grid_renders_trials', async () => {
    const { api } = fakeApi({
      'GET /api/v1/bench/runs': () => [NEW, OLD].map(({ trials: _, ...r }) => r),
      [`GET /api/v1/bench/runs/${NEW.id}`]: () => NEW,
      [`GET /api/v1/bench/runs/${OLD.id}`]: () => OLD,
    });
    const { container } = render(Bench, { api });

    // The newest run opens by default; its grid has one cell per trial, k per row.
    const grid = await screen.findByRole('table', { name: 'Trials per case' });
    const rows = within(grid).getAllByRole('row');
    expect(rows.map((r) => within(r).getByRole('rowheader').textContent)).toEqual(['echo', 'add']);
    const echoCells = rows[0]!.querySelectorAll('[data-trial]');
    expect([...echoCells].map((c) => c.textContent)).toEqual(['✓', '✗', '✓', '✗']);
    expect(screen.getByLabelText('echo attempt 1: failed').getAttribute('title')).toContain(
      'the MCP server exited',
    );
    expect(rows[1]!.querySelectorAll('[data-trial="pass"]')).toHaveLength(4);
    const cellGrid = rows[0]!.querySelector('[role="cell"]') as HTMLElement;
    expect(cellGrid.getAttribute('style')).toContain('repeat(2, 1.5rem)');

    // pass@k vs pass^k: echo 2/4 → pass@1 0.50, pass@2 0.83, pass^2 0.17.
    const scores = screen.getByRole('table', { name: 'Scores' });
    const echoRow = within(scores).getByText('echo').closest('tr')!;
    expect([...echoRow.querySelectorAll('td')].map((td) => td.textContent?.trim())).toEqual([
      'echo',
      '2/4',
      '0.50',
      '0.83',
      '0.17',
    ]);

    // The latency chart: three bars per case, p99 the longest.
    const chart = screen.getByRole('img', { name: /latency per case/ });
    expect(chart.tagName.toLowerCase()).toBe('svg');
    expect(container.querySelectorAll('rect[data-bar]')).toHaveLength(6);
    const width = (key: string) =>
      Number(container.querySelector(`rect[data-bar="add:${key}"]`)!.getAttribute('width'));
    expect(width('p99')).toBeGreaterThan(width('p50'));

    // Compare against the older run: echo regressed, add didn't.
    await fireEvent.change(screen.getByLabelText('Compare against run'), {
      target: { value: OLD.id },
    });
    const compare = await screen.findByRole('table', { name: 'Comparison' });
    const echo = within(compare).getByText('echo').closest('tr')!;
    expect(echo.textContent).toContain('regressed');
    expect(echo.textContent).toContain('1.00');
    expect(within(compare).getByText('add').closest('tr')!.textContent).not.toContain('regressed');

    // Picking another run shows it.
    await fireEvent.click(screen.getByText(OLD.id.slice(-8)));
    await waitFor(() =>
      expect(
        screen.getByRole('heading', { level: 2, name: /01JOLD0000000000000OLDRUN/ }),
      ).toBeTruthy(),
    );
  });

  it('shows an empty state without runs', async () => {
    const { api } = fakeApi({ 'GET /api/v1/bench/runs': () => [] });
    render(Bench, { api });
    expect(await screen.findByText(/No runs yet/)).toBeTruthy();
  });

  it('add_to_bench_shows_yaml_and_copies', async () => {
    const yaml =
      '- id: query-7\n  call: { tool: "query", args: {"sql":"x"} }\n  expect: { no_error: true, output_schema_valid: true }\n';
    const posts: unknown[] = [];
    const { api } = fakeApi({
      'POST /api/v1/bench/export-case': (body) => {
        posts.push(body);
        return { yaml, case: {}, server: 'db' };
      },
    });
    const writeText = vi.fn(async () => {});
    render(AddToBench, { api, frameId: 7, clipboard: { writeText } });
    await fireEvent.click(screen.getByRole('button', { name: 'Add to bench suite' }));
    const pre = await screen.findByLabelText('Bench case YAML');
    expect(pre.textContent).toBe(yaml);
    expect(posts).toEqual([{ frame_id: 7 }]);
    await fireEvent.click(screen.getByRole('button', { name: 'Copy' }));
    expect(writeText).toHaveBeenCalledWith(yaml);
    expect(await screen.findByText('copied')).toBeTruthy();
  });
});

describe('bench scoring', () => {
  it('matches the CLI formulas', () => {
    expect(passAtK(4, 2, 2)).toBeCloseTo(5 / 6);
    expect(passHatK(4, 2, 2)).toBeCloseTo(1 / 6);
    expect(passHatK(5, 5, 5)).toBe(1);
    expect(passAtK(5, 0, 5)).toBe(0);
    expect(passHatK(2, 2, 3)).toBe(0);
    expect(percentile([5, 1, 3, 2, 4], 50)).toBe(3);
    expect(percentile([5, 1, 3, 2, 4], 95)).toBe(5);
    expect(percentile([], 95)).toBeNull();
  });

  it('compares like bench compare', () => {
    const before = caseStats(OLD.trials, 2);
    const after = caseStats(NEW.trials, 2);
    const deltas = compareStats(before, after);
    expect(deltas.map((d) => [d.id, d.regressed])).toEqual([
      ['echo', true],
      // add: p95 100 → 103 ms is under 20 %.
      ['add', false],
    ]);
    // p95 100 → 130 ms is +30 % and +30 ms: slower.
    const slow = caseStats(
      [0, 1, 2, 3].map((i) => trial('add', i, true, 100 + i * 10)),
      2,
    );
    expect(compareStats(before, slow).find((d) => d.id === 'add')!.regressed).toBe(true);
    // Sub-5 ms jitter is not a regression.
    const jitter = caseStats([trial('x', 0, true, 1.2)], 1);
    const slower = caseStats([trial('x', 0, true, 1.6)], 1);
    expect(compareStats(jitter, slower)[0]!.regressed).toBe(false);
  });
});
