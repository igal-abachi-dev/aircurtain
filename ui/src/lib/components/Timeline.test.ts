import { render } from '@testing-library/svelte';
import { describe, expect, it } from 'vitest';
import { FrameStore, MAX_ROWS } from '../stores/frames.svelte';
import { row } from '../test-data';
import { groupRows, groupStatus, STATUS_CLASSES } from '../timeline';
import StatusBadge from './StatusBadge.svelte';

describe('timeline', () => {
  it('pairs_request_and_response', () => {
    const request = row({ id: 10 });
    const notification = row({ id: 11, kind: 'notification', method: 'notifications/progress' });
    const response = row({
      id: 12,
      kind: 'response',
      direction: 'server_to_host',
      pair_id: 10,
      latency_us: 900,
    });
    // The request arrived before its response was linked: still one group.
    const groups = groupRows([response, notification, request]);
    expect(groups).toHaveLength(2);
    expect(groups[0]?.request?.id).toBe(10);
    expect(groups[0]?.response?.id).toBe(12);
    expect(groups[1]?.other?.id).toBe(11);

    // The live store does the same incrementally.
    const store = new FrameStore();
    store.ingest(request);
    store.ingest(notification);
    store.ingest(response);
    store.ingest(response); // duplicates are ignored
    expect(store.groups).toHaveLength(2);
    expect(store.groups[0]?.response?.latency_us).toBe(900);
    expect(store.size).toBe(3);
  });

  it('status_badge_colors', () => {
    const statuses = ['allowed', 'mutated', 'denied', 'held', 'mocked', 'synthetic'];
    const classes = statuses.map((status) => {
      const { container } = render(StatusBadge, { props: { status } });
      const badge = container.querySelector<HTMLElement>('.status-badge');
      expect(badge?.textContent).toBe(status);
      return badge?.className ?? '';
    });
    const colors = classes.map((c) => /bg-(\w+)-/.exec(c)?.[1]);
    expect(new Set(colors).size).toBe(statuses.length);
    expect(colors[2]).toBe('red');
    expect(Object.keys(STATUS_CLASSES)).toEqual(expect.arrayContaining(statuses));
    expect(
      groupStatus({
        key: 1,
        request: row({ status: 'allowed' }),
        response: row({ status: 'denied' }),
        other: null,
      }),
    ).toBe('denied');
  });

  it('caps rows in memory', () => {
    const store = new FrameStore();
    for (let id = 1; id <= MAX_ROWS + 10; id += 1) store.add(row({ id }));
    expect(store.size).toBe(MAX_ROWS);
    expect(store.groups[0]?.key).toBe(11);
    expect(store.hasOlder).toBe(true);
  });
});
