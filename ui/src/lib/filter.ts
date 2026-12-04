// The timeline filter language (plan §12.1 #2):
//   method:tools/call tool:query status:denied "free text"
// Known keys map to API query parameters; anything else is free text (FTS-backed).
import type { FrameSearch } from './api/client';

export type FilterKey = 'method' | 'name' | 'status' | 'session';

export interface Chip {
  key: FilterKey | 'text';
  value: string;
}

export interface ParsedFilter {
  chips: Chip[];
  params: FrameSearch;
}

const KEYS: Record<string, FilterKey> = {
  method: 'method',
  tool: 'name',
  name: 'name',
  prompt: 'name',
  uri: 'name',
  status: 'status',
  session: 'session',
};

/** Splits on whitespace, keeping `"quoted text"` (and `key:"quoted value"`) together. */
export function tokenize(query: string): string[] {
  const tokens: string[] = [];
  const pattern = /(?:[^\s"]+)?"([^"]*)"?|[^\s"]+/g;
  for (const match of query.matchAll(pattern)) {
    const raw = match[0];
    tokens.push(raw);
  }
  return tokens;
}

function unquote(text: string): string {
  return text.replace(/^"/, '').replace(/"$/, '');
}

export function parseFilter(query: string): ParsedFilter {
  const chips: Chip[] = [];
  const text: string[] = [];
  const params: FrameSearch = {};
  for (const token of tokenize(query)) {
    const colon = token.indexOf(':');
    const key =
      colon > 0 && !token.startsWith('"') ? KEYS[token.slice(0, colon).toLowerCase()] : undefined;
    const value = colon > 0 ? unquote(token.slice(colon + 1)) : '';
    if (key && value) {
      chips.push({ key, value });
      params[key] = value;
      continue;
    }
    const free = unquote(token);
    if (free) {
      chips.push({ key: 'text', value: free });
      text.push(free);
    }
  }
  if (text.length) params.q = text.join(' ');
  return { chips, params };
}
