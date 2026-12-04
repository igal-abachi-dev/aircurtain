import { get } from 'svelte/store';
import { describe, expect, it } from 'vitest';
import { LiveFeed } from './ws';

class MockSocket {
  static all: MockSocket[] = [];
  sent: unknown[] = [];
  readyState: 0 | 1 | 2 | 3 = 0;
  onopen: ((ev: Event) => unknown) | null = null;
  onmessage: ((ev: MessageEvent) => unknown) | null = null;
  onclose: ((ev: CloseEvent) => unknown) | null = null;
  onerror: ((ev: Event) => unknown) | null = null;
  constructor(readonly url: string) {
    MockSocket.all.push(this);
  }
  send(data: string) {
    this.sent.push(JSON.parse(data));
  }
  close() {
    this.readyState = 3;
  }
  open() {
    this.readyState = 1;
    this.onopen?.(new Event('open'));
  }
  emit(event: unknown) {
    this.onmessage?.(new MessageEvent('message', { data: JSON.stringify(event) }));
  }
  drop(code = 1006) {
    this.readyState = 3;
    this.onclose?.({ code } as CloseEvent);
  }
}

function frame(id: number) {
  return {
    type: 'frame',
    frame: {
      id,
      session_id: 's',
      seq: id,
      ts_us: 0,
      direction: 'host_to_server',
      kind: 'request',
      method: 'tools/call',
      rpc_id: String(id),
      name: null,
      status: 'allowed',
      origin: 'live',
      pair_id: null,
      latency_us: null,
      size: 1,
    },
  };
}

describe('live feed', () => {
  it('ws_reconnect_resumes_from_last_id', () => {
    MockSocket.all = [];
    const timers: { fn: () => void; ms: number }[] = [];
    const feed = new LiveFeed({
      url: 'ws://hub/api/v1/stream',
      token: () => 'tok',
      session: 's',
      socket: (url) => new MockSocket(url),
      setTimer: (fn, ms) => timers.push({ fn, ms }),
      clearTimer: () => {},
    });
    const seen: number[] = [];
    feed.onEvent((e) => {
      if (e.type === 'frame') seen.push(e.frame.id);
    });
    feed.start();
    const first = MockSocket.all[0]!;
    first.open();
    expect(first.sent[0]).toEqual({ type: 'auth', token: 'tok' });
    first.emit({ type: 'ready' });
    expect(first.sent[1]).toEqual({ type: 'subscribe', session: 's', since: null });
    first.emit({ type: 'subscribed', last: 3 });
    expect(get(feed.status)).toBe('live');
    first.emit(frame(4));
    first.emit(frame(5));

    // Drops: backoff grows 0.5 s → 1 s → … and resets once subscribed again.
    first.drop();
    expect(get(feed.status)).toBe('reconnecting');
    expect(timers.map((t) => t.ms)).toEqual([500]);
    timers[0]!.fn();
    const second = MockSocket.all[1]!;
    second.drop();
    expect(timers.map((t) => t.ms)).toEqual([500, 1000]);
    timers[1]!.fn();
    const third = MockSocket.all[2]!;
    third.open();
    third.emit({ type: 'ready' });
    expect(third.sent[1]).toEqual({ type: 'subscribe', session: 's', since: 5 });
    third.emit({ type: 'subscribed', last: 5 });
    third.emit(frame(6));
    expect(seen).toEqual([4, 5, 6]);
    third.drop();
    expect(timers.at(-1)?.ms).toBe(500);
    expect(LiveFeed.backoff(10)).toBe(10_000);
  });

  it('stops on a rejected token', () => {
    MockSocket.all = [];
    const timers: unknown[] = [];
    const feed = new LiveFeed({
      url: 'ws://hub',
      token: () => 'bad',
      socket: (url) => new MockSocket(url),
      setTimer: (fn) => timers.push(fn),
    });
    feed.start();
    MockSocket.all[0]!.drop(4401);
    expect(get(feed.status)).toBe('unauthorized');
    expect(timers).toHaveLength(0);
  });
});
