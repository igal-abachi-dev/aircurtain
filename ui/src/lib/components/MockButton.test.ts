import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { describe, expect, it, vi } from 'vitest';
import { ApiClient } from '../api/client';
import MockButton from './MockButton.svelte';

const request = {
  jsonrpc: '2.0',
  id: 4,
  method: 'tools/call',
  params: { name: 'get_weather', arguments: { city: 'Paris' } },
};
const response = { jsonrpc: '2.0', id: 4, result: { content: [{ type: 'text', text: '18C' }] } };

function fake() {
  const calls: { url: string; method: string; body: unknown }[] = [];
  const fetcher = vi.fn(async (url: string, init: RequestInit) => {
    calls.push({ url, method: String(init.method), body: JSON.parse(String(init.body)) });
    return new Response(JSON.stringify({ id: 'mock_1' }), { status: 200 });
  });
  return { api: new ApiClient(() => 't', fetcher as unknown as typeof fetch), calls };
}

describe('MockButton', () => {
  it('mock_button_creates_rule', async () => {
    const { api, calls } = fake();
    render(MockButton, { props: { api, session: 's1', request, response } });
    const button = screen.getByRole('button', { name: 'Mock this response' });
    await fireEvent.click(button);
    expect(await screen.findByRole('status')).toHaveProperty('textContent', 'mock mock_1 added');
    expect(calls).toEqual([
      {
        url: '/api/v1/sessions/s1/mocks',
        method: 'POST',
        body: {
          tool: 'get_weather',
          args: { exact: { city: 'Paris' } },
          result: { content: [{ type: 'text', text: '18C' }] },
        },
      },
    ]);
    // Subset mode.
    await fireEvent.change(screen.getByLabelText('Argument match'), {
      target: { value: 'subset' },
    });
    await fireEvent.click(button);
    await waitFor(() => expect(calls).toHaveLength(2));
    expect((calls[1]?.body as { args: unknown }).args).toEqual({ subset: { city: 'Paris' } });
  });

  it('hidden for a non-tool frame and disabled for an ended session', () => {
    const { api } = fake();
    const { unmount } = render(MockButton, {
      props: { api, session: 's1', request: { method: 'prompts/get' }, response },
    });
    expect(screen.queryByRole('button')).toBeNull();
    unmount();
    render(MockButton, { props: { api, session: 's1', request, response, live: false } });
    expect((screen.getByRole('button') as HTMLButtonElement).disabled).toBe(true);
  });
});
