// Bench scoring for the UI (plan §11.3), the same formulas as crates/ac-bench/src/score.rs:
// pass@k = 1 − C(n−c, k)/C(n, k), pass^k = C(c, k)/C(n, k), as running products.
import type { BenchTrialDto } from './api/client';

/** At least one of k trials (drawn from the n run) passed. */
export function passAtK(n: number, c: number, k: number): number {
  if (k <= 0 || n <= 0 || k > n) return 0;
  c = Math.min(c, n);
  if (n - c < k) return 1;
  let product = 1;
  for (let i = 0; i < k; i++) product *= (n - c - i) / (n - i);
  return 1 - product;
}

/** All k trials passed. */
export function passHatK(n: number, c: number, k: number): number {
  if (k <= 0 || n <= 0 || k > n) return 0;
  c = Math.min(c, n);
  if (c < k) return 0;
  let product = 1;
  for (let i = 0; i < k; i++) product *= (c - i) / (n - i);
  return product;
}

/** The nearest-rank percentile `p` (0–100) of `values`; null when empty. */
export function percentile(values: number[], p: number): number | null {
  if (values.length === 0) return null;
  const sorted = [...values].sort((a, b) => a - b);
  const rank = Math.max(1, Math.ceil((p / 100) * sorted.length));
  return sorted[Math.min(rank, sorted.length) - 1] ?? null;
}

/** One case of a run. */
export interface CaseStats {
  id: string;
  /** By attempt. */
  trials: BenchTrialDto[];
  n: number;
  c: number;
  passAt1: number;
  passAtK: number;
  passHatK: number;
  p50: number | null;
  p95: number | null;
  p99: number | null;
}

/** Per-case scores of `trials` at `k`, cases in first-seen order. */
export function caseStats(trials: BenchTrialDto[], k: number): CaseStats[] {
  const byCase = new Map<string, BenchTrialDto[]>();
  for (const trial of trials) {
    const list = byCase.get(trial.case_id) ?? [];
    list.push(trial);
    byCase.set(trial.case_id, list);
  }
  return [...byCase].map(([id, list]) => {
    const sorted = [...list].sort((a, b) => a.attempt - b.attempt);
    const n = sorted.length;
    const c = sorted.filter((t) => t.passed).length;
    const latencies = sorted.flatMap((t) => (t.latency_ms === null ? [] : [t.latency_ms]));
    const kk = Math.min(k, n);
    return {
      id,
      trials: sorted,
      n,
      c,
      passAt1: passAtK(n, c, 1),
      passAtK: passAtK(n, c, kk),
      passHatK: passHatK(n, c, kk),
      p50: percentile(latencies, 50),
      p95: percentile(latencies, 95),
      p99: percentile(latencies, 99),
    };
  });
}

/** One case of B against A. */
export interface CaseDelta {
  id: string;
  a: CaseStats | null;
  b: CaseStats | null;
  /** pass^k down by 0.1 or more, or p95 up by 20 % and 5 ms or more (as `bench compare`). */
  regressed: boolean;
}

/** Cases of `b` against `a` (b's order, then cases only in a). */
export function compareStats(a: CaseStats[], b: CaseStats[]): CaseDelta[] {
  const out: CaseDelta[] = b.map((cb) => {
    const ca = a.find((x) => x.id === cb.id) ?? null;
    const dropped = ca !== null && ca.passHatK - cb.passHatK >= 0.1 - 1e-9;
    const slower =
      ca?.p95 != null &&
      cb.p95 !== null &&
      ca.p95 > 0 &&
      cb.p95 >= ca.p95 * 1.2 &&
      cb.p95 - ca.p95 >= 5;
    return { id: cb.id, a: ca, b: cb, regressed: dropped || slower };
  });
  for (const ca of a) {
    if (!b.some((x) => x.id === ca.id)) out.push({ id: ca.id, a: ca, b: null, regressed: false });
  }
  return out;
}

/** `0.8333` → `0.83`; `-` for null. */
export function ratio(value: number | null | undefined): string {
  return value === null || value === undefined ? '-' : value.toFixed(2);
}

/** `12.345` → `12.3 ms`; `-` for null. */
export function millis(value: number | null | undefined): string {
  return value === null || value === undefined ? '-' : `${value.toFixed(1)} ms`;
}
