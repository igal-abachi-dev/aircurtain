// A tiny hash router (plan §12.1: no SvelteKit). Routes live after `#`, so the hub only
// ever serves index.html and the token fragment never reaches a server log.
import { readable, type Readable } from 'svelte/store';

export type Route =
  | { name: 'home' }
  | { name: 'session'; id: string }
  | { name: 'frame'; id: number }
  | { name: 'catalog'; server: string }
  | { name: 'policy' }
  | { name: 'approvals' }
  | { name: 'bench' }
  | { name: 'not_found'; path: string };

/** Views that later epics build, with the backlog key that delivers them. */
export const COMING: Partial<Record<Route['name'], string>> = {
  catalog: 'E10-EN04-T07',
  policy: 'E10-EN04-T07',
  approvals: 'E11-EN03-T04',
  bench: 'E12-S01-T04',
};

/** Parses a location hash (`#/sessions/abc`, with or without the `#`). */
export function parseRoute(hash: string): Route {
  const path = (hash.startsWith('#') ? hash.slice(1) : hash).split('?')[0] ?? '';
  const parts = path.split('/').filter(Boolean).map(decodeURIComponent);
  const [head, arg] = parts;
  if (parts.length === 0) return { name: 'home' };
  if (head === 'sessions' && arg && parts.length === 2) return { name: 'session', id: arg };
  if (head === 'frames' && arg && parts.length === 2 && /^\d+$/.test(arg)) {
    return { name: 'frame', id: Number(arg) };
  }
  if (head === 'catalog' && arg && parts.length === 2) return { name: 'catalog', server: arg };
  if (parts.length === 1 && (head === 'policy' || head === 'approvals' || head === 'bench')) {
    return { name: head };
  }
  return { name: 'not_found', path };
}

/** The hash for a route. */
export function href(route: Route): string {
  switch (route.name) {
    case 'home':
      return '#/';
    case 'session':
      return `#/sessions/${encodeURIComponent(route.id)}`;
    case 'frame':
      return `#/frames/${route.id}`;
    case 'catalog':
      return `#/catalog/${encodeURIComponent(route.server)}`;
    case 'not_found':
      return `#/${route.path}`;
    default:
      return `#/${route.name}`;
  }
}

/** The current route, updated on `hashchange`. */
export const route: Readable<Route> = readable<Route>(
  typeof location === 'undefined' ? { name: 'home' } : parseRoute(location.hash),
  (set) => {
    const update = () => set(parseRoute(location.hash));
    window.addEventListener('hashchange', update);
    return () => window.removeEventListener('hashchange', update);
  },
);

export function navigate(target: Route): void {
  location.hash = href(target);
}
