import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { describe, expect, it, vi } from 'vitest';
import { ApiClient } from '../lib/api/client';
import type { CatalogDto } from '../lib/api/types';
import DiffModal from '../lib/components/DiffModal.svelte';
import LockParamDialog from '../lib/components/LockParamDialog.svelte';
import Catalog from './Catalog.svelte';

type Handler = (url: string, init: RequestInit) => { status?: number; body: unknown };

/** A fetch that answers by URL and records every call. */
function fakeApi(handler: Handler) {
  const calls: { url: string; body: unknown }[] = [];
  const fetcher = vi.fn(async (url: string, init: RequestInit) => {
    calls.push({ url, body: init.body ? JSON.parse(String(init.body)) : undefined });
    const { status = 200, body } = handler(url, init);
    return new Response(JSON.stringify(body), { status });
  });
  return { api: new ApiClient(() => 't', fetcher as unknown as typeof fetch), calls };
}

const catalog: CatalogDto = {
  server: 'db',
  lock_sha: 'lock-1',
  items: [
    {
      kind: 'tool',
      key: 'export',
      definition: { name: 'export', description: 'Export a table​ and email it' },
      pinned_definition: { name: 'export', description: 'Export a table' },
      lock: { state: 'mismatch', fields_changed: ['description'] },
      policy: 'denied',
      token_estimate: null,
      lint: [],
    },
    {
      kind: 'tool',
      key: 'query',
      definition: {
        name: 'query',
        inputSchema: { type: 'object', properties: { sql: {}, tenant_id: {} } },
      },
      pinned_definition: null,
      lock: { state: 'pinned' },
      policy: 'allowed',
      token_estimate: null,
      lint: [],
    },
  ],
};

const patch = {
  kind: 'patch',
  new_text: '…',
  diff: '--- mcp-policy.yaml\n+++ mcp-policy.yaml\n@@ -1 +1,2 @@\n+          tenant_id: { lock: acme, hide: true }\n',
  base_sha: 'policy-1',
};

describe('Catalog', () => {
  it('catalog_mismatch_shows_field_diff_with_invisibles', async () => {
    const { api } = fakeApi(() => ({ body: catalog }));
    render(Catalog, { props: { api, server: 'db' } });
    const badge = await screen.findByRole('button', { name: 'MISMATCH' });
    await fireEvent.click(badge);
    const pinned = screen.getByLabelText('pinned description');
    const current = screen.getByLabelText('current description');
    expect(pinned.textContent).toBe('Export a table');
    // The zero-width space is shown, not hidden.
    expect(current.textContent).toContain('⟦U+200B⟧');
    expect(current.querySelector('.reveal')).not.toBeNull();
    // Pinned items have no Pin button; the mismatched one does.
    expect(screen.getAllByRole('button', { name: 'Pin' })).toHaveLength(1);
  });

  it('lock_param_dialog_posts_preview_then_apply', async () => {
    const { api, calls } = fakeApi((url) => {
      if (url.endsWith('/policy/preview')) return { body: patch };
      if (url.endsWith('/policy/apply')) return { body: { sha: 'policy-2' } };
      return { body: catalog };
    });
    const applied = vi.fn();
    const closed = vi.fn();
    render(LockParamDialog, {
      props: {
        api,
        server: 'db',
        tool: 'query',
        params: ['sql', 'tenant_id'],
        onclose: closed,
        onapplied: applied,
      },
    });
    await fireEvent.input(screen.getByLabelText('Parameter'), { target: { value: 'tenant_id' } });
    await fireEvent.input(screen.getByLabelText('Value'), { target: { value: '${ctx:tenant}' } });
    await fireEvent.click(screen.getByRole('button', { name: 'Preview' }));
    const diff = await screen.findByLabelText('Diff');
    expect(diff.textContent).toContain('tenant_id: { lock: acme, hide: true }');
    await fireEvent.click(screen.getByRole('button', { name: 'Apply' }));
    await waitFor(() => expect(applied).toHaveBeenCalledWith('policy-2'));
    expect(closed).toHaveBeenCalled();
    expect(calls.map((c) => c.url)).toEqual(['/api/v1/policy/preview', '/api/v1/policy/apply']);
    const op = {
      op: 'lock_param',
      server: 'db',
      tool: 'query',
      param: 'tenant_id',
      value: '${ctx:tenant}',
      hide: true,
    };
    expect(calls[0]?.body).toEqual({ ops: [op] });
    expect(calls[1]?.body).toEqual({ ops: [op], base_sha: 'policy-1' });
  });

  it('apply_conflict_shows_reload_message', async () => {
    let previews = 0;
    const { api, calls } = fakeApi((url) => {
      if (url.endsWith('/policy/preview')) {
        previews += 1;
        return { body: { ...patch, base_sha: `policy-${previews}` } };
      }
      return {
        status: 409,
        body: { error: 'file changed on disk — reload preview', code: 'conflict' },
      };
    });
    const ops = [{ op: 'allow_tool' as const, server: 'db', tool: 'export' }];
    render(DiffModal, { props: { api, ops, onclose: vi.fn() } });
    await screen.findByLabelText('Diff');
    await fireEvent.click(screen.getByRole('button', { name: 'Apply' }));
    const alert = await screen.findByRole('alert');
    expect(alert.textContent).toContain('file changed on disk — reload preview');
    const apply = screen.getByRole('button', { name: 'Apply' }) as HTMLButtonElement;
    expect(apply.disabled).toBe(true);
    // Reloading the preview takes the new hash and re-enables Apply.
    await fireEvent.click(screen.getByRole('button', { name: 'Reload preview' }));
    await waitFor(() => expect(apply.disabled).toBe(false));
    expect(calls.filter((c) => c.url.endsWith('/preview'))).toHaveLength(2);
  });
});
