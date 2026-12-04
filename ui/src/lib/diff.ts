// What aircurtain changed between the ingress frame and the forwarded one (Diff tab).
import { create } from 'jsondiffpatch';

export interface Change {
  /** `params.arguments.path` (array items as `[3]`). */
  path: string;
  kind: 'added' | 'removed' | 'changed';
  before?: unknown;
  after?: unknown;
}

// No text diffing (no diff-match-patch): a changed string shows both whole values.
const differ = create({ arrays: { detectMove: false } });

function join(path: string, key: string, inArray: boolean): string {
  if (inArray) return `${path}[${key}]`;
  return path ? `${path}.${key}` : key;
}

function walk(delta: unknown, path: string, out: Change[]): void {
  if (Array.isArray(delta)) {
    if (delta.length === 1) out.push({ path, kind: 'added', after: delta[0] });
    else if (delta.length === 2)
      out.push({ path, kind: 'changed', before: delta[0], after: delta[1] });
    else if (delta.length === 3 && delta[2] === 0)
      out.push({ path, kind: 'removed', before: delta[0] });
    return;
  }
  if (delta === null || typeof delta !== 'object') return;
  const record = delta as Record<string, unknown>;
  const inArray = record._t === 'a';
  for (const [key, child] of Object.entries(record)) {
    if (key === '_t') continue;
    const index = inArray && key.startsWith('_') ? key.slice(1) : key;
    walk(child, join(path, index, inArray), out);
  }
}

/** The changes from `before` to `after`, in document order. */
export function diffEntries(before: unknown, after: unknown): Change[] {
  const delta = differ.diff(before, after);
  const out: Change[] = [];
  if (delta !== undefined) walk(delta, '', out);
  return out;
}

/** Parses frame bytes as JSON (`undefined` when they aren't). */
export function parseBody(text: string | null | undefined): unknown {
  if (!text) return undefined;
  try {
    return JSON.parse(text);
  } catch {
    return undefined;
  }
}
