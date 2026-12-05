import { fireEvent, render, screen } from '@testing-library/svelte';
import { describe, expect, it, vi } from 'vitest';
import { ApiClient } from '../api/client';
import { cliCommand } from '../cli';
import { session } from '../test-data';
import ReplayEditor from './ReplayEditor.svelte';

const call = {
  jsonrpc: '2.0',
  id: 1,
  method: 'tools/call',
  params: { name: 'echo', arguments: { text: 'hi' } },
};

function api(fetcher = vi.fn()): ApiClient {
  return new ApiClient(() => 't', fetcher as unknown as typeof fetch);
}

describe('ReplayEditor', () => {
  it('replay_button_disabled_for_invalid_json', async () => {
    render(ReplayEditor, {
      props: {
        request: call,
        frameId: 1,
        session: session(),
        api: api(),
        plain: true,
        initialText: '{"jsonrpc":',
      },
    });
    const button = screen.getByRole('button', { name: 'Replay' }) as HTMLButtonElement;
    expect(button.disabled).toBe(true);
    expect(screen.getByRole('alert').textContent).toContain('Invalid JSON');
    await fireEvent.input(screen.getByLabelText('Request JSON'), {
      target: { value: JSON.stringify(call) },
    });
    expect(button.disabled).toBe(false);
  });

  it('live_target_disabled_for_initialize', () => {
    const initialize = { jsonrpc: '2.0', id: 0, method: 'initialize', params: {} };
    render(ReplayEditor, {
      props: { request: initialize, frameId: 1, session: session(), api: api(), plain: true },
    });
    const live = screen.getByLabelText('Live') as HTMLInputElement;
    const sandbox = screen.getByLabelText('Sandbox') as HTMLInputElement;
    expect(live.disabled).toBe(true);
    expect(sandbox.checked).toBe(true);
    expect(screen.getByText(/initialize can only be replayed in a sandbox/)).toBeTruthy();
  });

  it('live target disabled for an ended session', () => {
    render(ReplayEditor, {
      props: {
        request: call,
        frameId: 1,
        session: session({ live: false, replayable: false }),
        api: api(),
        plain: true,
      },
    });
    expect((screen.getByLabelText('Live') as HTMLInputElement).disabled).toBe(true);
  });

  it('shows_result_side_by_side', async () => {
    const fetcher = vi.fn(
      async () =>
        new Response(
          JSON.stringify({
            synthetic_id: 'ac-replay-1',
            response: {
              jsonrpc: '2.0',
              id: 'ac-replay-1',
              result: { content: [{ type: 'text', text: 'edited!' }] },
            },
            pid: null,
          }),
        ),
    );
    render(ReplayEditor, {
      props: {
        request: call,
        frameId: 3,
        session: session(),
        original: { jsonrpc: '2.0', id: 1, result: { content: [{ type: 'text', text: 'hi' }] } },
        api: api(fetcher),
        plain: true,
      },
    });
    await fireEvent.click(screen.getByRole('button', { name: 'Replay' }));
    const compare = await screen.findByTestId('replay-compare');
    expect(compare.textContent).toContain('Original response');
    expect(compare.textContent).toContain('Replay result');
    expect(compare.textContent).toContain('hi');
    expect(compare.textContent).toContain('edited!');
    const [url, init] = fetcher.mock.calls[0] as unknown as [string, RequestInit];
    expect(url).toBe('/api/v1/sessions/s1/replay');
    expect(JSON.parse(String(init.body))).toEqual({ frame_id: 3, request: call, target: 'live' });
  });

  it('mounts CodeMirror', async () => {
    const { container } = render(ReplayEditor, {
      props: { request: call, frameId: 1, session: session(), api: api() },
    });
    await vi.waitFor(() => expect(container.querySelector('.cm-editor')).toBeTruthy());
  });
});

describe('cli', () => {
  it('builds the aircurtain replay command', () => {
    expect(cliCommand(12, 'live')).toBe('aircurtain replay 12');
    expect(cliCommand(12, 'sandbox')).toBe('aircurtain replay 12 --sandbox');
  });
});
