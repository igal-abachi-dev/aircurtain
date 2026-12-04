import { get } from 'svelte/store';
import { describe, expect, it, vi } from 'vitest';
import { ApiClient, ApiFailure, authProblem, EXPIRED_MESSAGE } from './client';
import { extractToken, stripToken, TOKEN_KEY } from './token';

function storage(): Storage {
  const data = new Map<string, string>();
  return {
    getItem: (k: string) => data.get(k) ?? null,
    setItem: (k: string, v: string) => void data.set(k, v),
  } as Storage;
}

describe('token', () => {
  it('token_extracted_and_removed_from_url', () => {
    const store = storage();
    const replaceState = vi.fn();
    const token = extractToken(
      { hash: '#/frames/7?t=s3cret', pathname: '/', search: '' },
      { replaceState, state: null },
      store,
    );
    expect(token).toBe('s3cret');
    expect(store.getItem(TOKEN_KEY)).toBe('s3cret');
    expect(replaceState).toHaveBeenCalledWith(null, '', '/#/frames/7');
    // The bare form the terminal prints.
    const replace = vi.fn();
    expect(
      extractToken(
        { hash: '#t=abc', pathname: '/', search: '' },
        { replaceState: replace, state: null },
        store,
      ),
    ).toBe('abc');
    expect(replace).toHaveBeenCalledWith(null, '', '/');
    // Later loads in the same tab use the stored token and leave the URL alone.
    const untouched = vi.fn();
    expect(
      extractToken(
        { hash: '#/policy', pathname: '/', search: '' },
        { replaceState: untouched, state: null },
        store,
      ),
    ).toBe('abc');
    expect(untouched).not.toHaveBeenCalled();
  });

  it('keeps other hash parameters', () => {
    expect(stripToken('#/x?a=1&t=z&b=2')).toEqual({ hash: '#/x?a=1&b=2', token: 'z' });
    expect(stripToken('#/x?t=z&b=2')).toEqual({ hash: '#/x?b=2', token: 'z' });
    expect(stripToken('#/x')).toEqual({ hash: '#/x', token: null });
  });
});

describe('api client', () => {
  it('sends the bearer token and parses ApiError', async () => {
    const fetcher = vi.fn(
      async () =>
        new Response(JSON.stringify({ error: 'no such frame', code: 'not_found' }), {
          status: 404,
        }),
    );
    const api = new ApiClient(() => 'tok', fetcher as unknown as typeof fetch);
    const failure = await api.frame(9).catch((e: unknown) => e);
    expect(failure).toBeInstanceOf(ApiFailure);
    expect((failure as ApiFailure).code).toBe('not_found');
    expect((failure as ApiFailure).message).toBe('no such frame');
    const init = (fetcher.mock.calls[0] as unknown as [string, RequestInit])[1];
    expect((init.headers as Record<string, string>).Authorization).toBe('Bearer tok');
    expect(init.redirect).toBe('error');
  });

  it('a 401 reports an expired token', async () => {
    const fetcher = vi.fn(async () => new Response('', { status: 401 }));
    const api = new ApiClient(() => 'old', fetcher as unknown as typeof fetch);
    await expect(api.sessions()).rejects.toThrow(EXPIRED_MESSAGE);
    expect(get(authProblem)).toBe(EXPIRED_MESSAGE);
  });

  it('encodes frame search parameters', async () => {
    const fetcher = vi.fn(async (_url: string) => new Response('{"items":[],"next_before":null}'));
    const api = new ApiClient(() => null, fetcher as unknown as typeof fetch);
    await api.frames({ session: 'a b', q: 'x', before: 10, method: '' });
    expect(fetcher.mock.calls[0]?.[0]).toBe('/api/v1/frames?session=a+b&q=x&before=10');
  });
});
