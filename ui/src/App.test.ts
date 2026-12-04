import { render, screen } from '@testing-library/svelte';
import { describe, expect, it, vi } from 'vitest';
import App from './App.svelte';
import { ApiClient } from './lib/api/client';
import { parseRoute } from './lib/router';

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
