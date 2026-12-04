// The API token (plan §9.6). The terminal prints `http://127.0.0.1:P/#t=<token>`; the
// fragment never goes over the wire. At startup it moves into sessionStorage (scoped to
// this tab) and is removed from the address bar, keeping any route part of the hash.

export const TOKEN_KEY = 'ac_token';

const TOKEN_PARAM = /(^|[?&])t=([^&]*)/;

/** The hash without its `t=` parameter (`#t=x` → ``, `#/frames/3?t=x` → `#/frames/3`). */
export function stripToken(hash: string): { hash: string; token: string | null } {
  const body = hash.startsWith('#') ? hash.slice(1) : hash;
  const match = TOKEN_PARAM.exec(body);
  if (!match) return { hash, token: null };
  const token = decodeURIComponent(match[2] ?? '');
  let rest = body.slice(0, match.index) + (match[1] === '?' ? '?' : (match[1] ?? ''));
  rest += body.slice(match.index + match[0].length).replace(/^&/, '');
  rest = rest.replace(/[?&]$/, '');
  return { hash: rest ? `#${rest}` : '', token: token || null };
}

/**
 * Moves a token from the URL into storage. Returns the token in effect (from the URL, or
 * one stored earlier in this tab).
 */
export function extractToken(
  loc: Pick<Location, 'hash' | 'pathname' | 'search'> = location,
  hist: Pick<History, 'replaceState' | 'state'> = history,
  storage: Pick<Storage, 'getItem' | 'setItem'> = sessionStorage,
): string | null {
  const { hash, token } = stripToken(loc.hash);
  if (token) {
    storage.setItem(TOKEN_KEY, token);
    hist.replaceState(hist.state, '', `${loc.pathname}${loc.search}${hash}`);
    return token;
  }
  return storage.getItem(TOKEN_KEY);
}
