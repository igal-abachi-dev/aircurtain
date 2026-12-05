import { fireEvent, render, screen } from '@testing-library/svelte';
import { describe, expect, it, vi } from 'vitest';
import { ApiClient } from '../api/client';
import type { FrameDetailDto } from '../api/types';
import { detail, row } from '../test-data';
import FrameDetail from './FrameDetail.svelte';

function apiWith(frames: Record<number, FrameDetailDto>): ApiClient {
  const fetcher = vi.fn(async (url: string | URL | Request) => {
    const id = Number(String(url).split('/').pop());
    const found = frames[id];
    return found
      ? new Response(JSON.stringify(found))
      : new Response('{"error":"no such frame","code":"not_found"}', { status: 404 });
  });
  return new ApiClient(() => 't', fetcher as unknown as typeof fetch);
}

describe('FrameDetail', () => {
  it('diff_tab_shows_changed_param', async () => {
    const forwarded =
      '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"query","arguments":{"limit":100,"tenant":"acme"}}}';
    const api = apiWith({
      5: detail({ frame: row({ id: 5, status: 'mutated' }), final: forwarded }),
    });
    const { container } = render(FrameDetail, { props: { id: 5, api, initialTab: 'diff' } });
    const table = await screen.findByRole('table');
    const rows = [...table.querySelectorAll('tbody tr')].map((tr) => [
      tr.getAttribute('data-kind'),
      ...[...tr.querySelectorAll('td')].map((td) => td.textContent),
    ]);
    expect(rows).toEqual([
      ['changed', 'params.arguments.limit', '10', '100'],
      ['added', 'params.arguments.tenant', '', '"acme"'],
    ]);
    expect(container.textContent).toContain('mutated');
  });

  it('reveals invisible characters in the raw tab', async () => {
    const raw = '{"jsonrpc":"2.0","id":1,"result":{"text":"hi\u{E0041}"}}';
    const api = apiWith({
      6: detail({ frame: row({ id: 6, kind: 'response' }), raw, body: JSON.parse(raw) }),
    });
    const { container } = render(FrameDetail, { props: { id: 6, api, initialTab: 'raw' } });
    // Both the Response tree and the Raw tab mark it.
    expect((await screen.findAllByText('⟦U+E0041⟧')).length).toBe(2);
    const active = container.querySelector('[role=tabpanel][data-state=active]');
    expect(active?.textContent).toContain('"text":"hi⟦U+E0041⟧"');
  });

  it('copy_cli_command_text', async () => {
    const writeText = vi.fn(async () => {});
    const api = apiWith({ 7: detail({ frame: row({ id: 7 }) }) });
    render(FrameDetail, { props: { id: 7, api, clipboard: { writeText } } });
    await fireEvent.click(await screen.findByText('Copy as CLI'));
    expect(writeText).toHaveBeenLastCalledWith('aircurtain replay 7');
    // From a response frame, the command replays its request.
    const fromResponse = apiWith({
      8: detail({ frame: row({ id: 8, kind: 'response', pair_id: 7 }) }),
      7: detail({ frame: row({ id: 7, pair_id: 8 }) }),
    });
    render(FrameDetail, { props: { id: 8, api: fromResponse, clipboard: { writeText } } });
    const buttons = await screen.findAllByText('Copy as CLI');
    await fireEvent.click(buttons.at(-1)!);
    expect(writeText).toHaveBeenLastCalledWith('aircurtain replay 7');
  });
});
