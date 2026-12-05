import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { describe, expect, it, vi } from 'vitest';
import { ApiClient } from '../lib/api/client';
import type { ApprovalDto, WsEvent } from '../lib/api/types';
import Approvals from './Approvals.svelte';

const NOW = 1_800_000_000_000;

function approval(id: string, tool: string, args: unknown = { path: '/tmp/a' }): ApprovalDto {
  return {
    hold_id: id,
    session_id: 's1',
    server: 'fs',
    tool,
    args,
    rule: tool,
    on_timeout: 'deny',
    created_at: NOW * 1000,
    expires_at: (NOW + 90_000) * 1000,
  };
}

/** A feed whose events the test pushes. */
function fakeFeed() {
  let listener: ((event: WsEvent) => void) | null = null;
  return {
    feed: {
      onEvent(l: (event: WsEvent) => void) {
        listener = l;
        return () => (listener = null);
      },
    },
    push: (event: WsEvent) => listener?.(event),
  };
}

/** Answers GET /api/v1/approvals from `pending`; POSTs wait for `release`. */
function fakeApi(pending: { items: ApprovalDto[] }) {
  const posts: { url: string; body: unknown }[] = [];
  let release: () => void = () => {};
  const fetcher = vi.fn(async (url: string, init: RequestInit) => {
    if (init.method === 'POST') {
      posts.push({ url, body: JSON.parse(String(init.body)) });
      await new Promise<void>((resolve) => (release = resolve));
      return new Response(null, { status: 204 });
    }
    return new Response(JSON.stringify(pending), { status: 200 });
  });
  return {
    api: new ApiClient(() => 't', fetcher as unknown as typeof fetch),
    posts,
    release: () => release(),
  };
}

describe('Approvals', () => {
  it('approvals_list_updates_on_ws_events', async () => {
    const pending = { items: [approval('h1', 'write_file', { path: 'a​b' })] };
    const { api } = fakeApi(pending);
    const { feed, push } = fakeFeed();
    render(Approvals, { props: { api, feed, now: () => NOW, plainEditor: true } });
    expect(await screen.findByLabelText('Held call write_file')).toBeTruthy();
    // Arguments with invisible characters revealed, the rule and a countdown.
    expect(document.body.textContent).toContain('⟦U+200B⟧');
    expect(document.querySelector('.countdown')?.textContent).toContain('1m 30s left');

    // A new hold arrives: the list reloads.
    pending.items = [...pending.items, approval('h2', 'delete_file')];
    push({
      type: 'hold_pending',
      hold_id: 'h2',
      session_id: 's1',
      frame_id: null,
      summary: 'fs.delete_file',
    });
    expect(await screen.findByLabelText('Held call delete_file')).toBeTruthy();

    // Decided elsewhere (CLI, another tab): it disappears.
    push({ type: 'hold_resolved', hold_id: 'h1', session_id: 's1', decision: 'approved' });
    await waitFor(() => expect(screen.queryByLabelText('Held call write_file')).toBeNull());
    expect(screen.getByLabelText('Held call delete_file')).toBeTruthy();
  });

  it('approve_button_single_submit', async () => {
    const { api, posts, release } = fakeApi({ items: [approval('h1', 'write_file')] });
    render(Approvals, { props: { api, now: () => NOW, plainEditor: true } });
    const approve = await screen.findByRole('button', { name: 'Approve' });
    await fireEvent.click(approve);
    await fireEvent.click(approve);
    await fireEvent.click(screen.getByRole('button', { name: 'Deny' }));
    // One request; every button disabled while it is in flight.
    expect(posts).toEqual([{ url: '/api/v1/approvals/h1', body: { decision: 'approve' } }]);
    for (const name of ['Approve', 'Deny', 'Edit & approve']) {
      expect((screen.getByRole('button', { name }) as HTMLButtonElement).disabled).toBe(true);
    }
    release();
    await waitFor(() => expect(screen.queryByLabelText('Held call write_file')).toBeNull());
  });

  it('edit and approve sends the edited arguments', async () => {
    const { api, posts, release } = fakeApi({ items: [approval('h1', 'write_file')] });
    render(Approvals, { props: { api, now: () => NOW, plainEditor: true } });
    await fireEvent.click(await screen.findByRole('button', { name: 'Edit & approve' }));
    const editor = screen.getByLabelText('Edited arguments for write_file');
    await fireEvent.input(editor, { target: { value: '[1]' } });
    expect(screen.getByRole('alert').textContent).toContain('JSON object');
    const send = screen.getByRole('button', { name: 'Approve edited' }) as HTMLButtonElement;
    expect(send.disabled).toBe(true);
    await fireEvent.input(editor, { target: { value: '{"path": "/tmp/b"}' } });
    await fireEvent.click(send);
    expect(posts).toEqual([
      {
        url: '/api/v1/approvals/h1',
        body: { decision: 'approve', edited_args: { path: '/tmp/b' } },
      },
    ]);
    release();
  });
});
