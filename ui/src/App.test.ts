import { fireEvent, render, screen } from '@testing-library/svelte';
import { tick } from 'svelte';
import { readable } from 'svelte/store';
import { describe, expect, it, vi } from 'vitest';
import App from './App.svelte';
import { ApiClient } from './lib/api/client';
import type { LiveFeed } from './lib/api/ws';
import type { WsEvent } from './lib/api/types';
import { parseRoute } from './lib/router';

/** A feed whose events the test pushes. */
function fakeFeed(): { feed: LiveFeed; push: (event: WsEvent) => void } {
  let listener: ((event: WsEvent) => void) | null = null;
  const feed = {
    dropped: 0,
    status: readable('live'),
    onEvent(l: (event: WsEvent) => void) {
      listener = l;
      return () => (listener = null);
    },
    start() {},
    stop() {},
  } as unknown as LiveFeed;
  return { feed, push: (event) => listener?.(event) };
}

function fakeApi(): ApiClient {
  const fetcher = vi.fn(async (url: string | URL | Request) => {
    const path = String(url);
    const body = path.startsWith('/api/v1/frames') ? { items: [], next_before: null } : [];
    return new Response(JSON.stringify(body), { status: 200 });
  });
  return new ApiClient(() => 'token', fetcher as unknown as typeof fetch);
}

describe('app shell', () => {
  it('renders the sidebar, top bar and main area', async () => {
    render(App, { props: { token: 'token', api: fakeApi(), feed: null } });
    expect(screen.getByText('RPC Optics', { exact: false })).toBeTruthy();
    expect(screen.getByRole('navigation', { name: 'Sessions' })).toBeTruthy();
    expect(screen.getByRole('status').textContent).toContain('hub');
    expect(screen.getByLabelText('Filter frames')).toBeTruthy();
    expect(await screen.findByText('No sessions yet.', { exact: false })).toBeTruthy();
  });

  it('shows lock alerts from the feed and dismisses them', async () => {
    const { feed, push } = fakeFeed();
    render(App, { props: { token: 'token', api: fakeApi(), feed } });
    push({
      type: 'lock_alert',
      session_id: 'S1',
      message: 'send_email changed since it was pinned',
    });
    await tick();
    const region = screen.getByRole('alert', { name: 'Lock alerts' });
    expect(region.textContent).toContain('send_email changed');
    await fireEvent.click(screen.getByRole('button', { name: 'Dismiss' }));
    expect(screen.queryByRole('alert', { name: 'Lock alerts' })).toBeNull();
  });

  it('warns without a token', () => {
    render(App, { props: { token: null, api: fakeApi(), feed: null } });
    expect(screen.getByRole('alert').textContent).toContain('No API token');
  });
});

describe('router', () => {
  it('parses every route', () => {
    expect(parseRoute('#/')).toEqual({ name: 'home' });
    expect(parseRoute('#/sessions/01ABC')).toEqual({ name: 'session', id: '01ABC' });
    expect(parseRoute('#/frames/42')).toEqual({ name: 'frame', id: 42 });
    expect(parseRoute('#/frames/x')).toEqual({ name: 'not_found', path: '/frames/x' });
    expect(parseRoute('#/catalog/github')).toEqual({ name: 'catalog', server: 'github' });
    expect(parseRoute('#/policy')).toEqual({ name: 'policy' });
    expect(parseRoute('#/approvals')).toEqual({ name: 'approvals' });
    expect(parseRoute('#/bench')).toEqual({ name: 'bench' });
  });
});
