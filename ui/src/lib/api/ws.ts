// The live feed client (plan §12.2 WS): auth, subscribe with `since`, reconnect with
// exponential backoff (0.5 s → 10 s), resume from the last frame id seen.
import { writable, type Readable } from 'svelte/store';
import type { WsEvent } from './types';

export type FeedStatus = 'connecting' | 'live' | 'reconnecting' | 'unauthorized' | 'closed';

export const BACKOFF_START_MS = 500;
export const BACKOFF_MAX_MS = 10_000;
/** The hub's close code for a bad token. */
export const CLOSE_UNAUTHORIZED = 4401;

type SocketLike = Pick<WebSocket, 'send' | 'close' | 'readyState'> & {
  onopen: ((ev: Event) => unknown) | null;
  onmessage: ((ev: MessageEvent) => unknown) | null;
  onclose: ((ev: CloseEvent) => unknown) | null;
  onerror: ((ev: Event) => unknown) | null;
};

export interface FeedOptions {
  url: string;
  token: () => string | null;
  session?: string | null;
  since?: number | null;
  socket?: (url: string) => SocketLike;
  setTimer?: (fn: () => void, ms: number) => unknown;
  clearTimer?: (handle: unknown) => void;
}

/** The URL of the stream on the page's own host. */
export function streamUrl(loc: Pick<Location, 'protocol' | 'host'> = location): string {
  return `${loc.protocol === 'https:' ? 'wss' : 'ws'}://${loc.host}/api/v1/stream`;
}

export class LiveFeed {
  /** The highest frame id received: the resume point. */
  lastId: number | null;
  /** Events lost to lag (reported by the hub as `dropped`). */
  dropped = 0;
  private socket: SocketLike | null = null;
  private attempt = 0;
  private timer: unknown = null;
  private stopped = false;
  private readonly listeners = new Set<(event: WsEvent) => void>();
  private readonly statusStore = writable<FeedStatus>('connecting');
  private readonly eventStore = writable<WsEvent | null>(null);
  private session: string | null;

  constructor(private readonly options: FeedOptions) {
    this.lastId = options.since ?? null;
    this.session = options.session ?? null;
  }

  /** Connection state. */
  get status(): Readable<FeedStatus> {
    return this.statusStore;
  }

  /** The latest event. */
  get events(): Readable<WsEvent | null> {
    return this.eventStore;
  }

  onEvent(listener: (event: WsEvent) => void): () => void {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  }

  start(): void {
    this.stopped = false;
    this.connect();
  }

  stop(): void {
    this.stopped = true;
    if (this.timer !== null) (this.options.clearTimer ?? clearTimeout)(this.timer as number);
    this.timer = null;
    this.socket?.close();
    this.socket = null;
    this.statusStore.set('closed');
  }

  /** Changes the session filter (re-subscribes on the open socket). */
  setSession(session: string | null): void {
    this.session = session;
    if (this.socket && this.socket.readyState === 1) this.subscribe();
  }

  /** The delay before reconnect attempt `n` (0-based). */
  static backoff(n: number): number {
    return Math.min(BACKOFF_START_MS * 2 ** n, BACKOFF_MAX_MS);
  }

  private connect(): void {
    const make = this.options.socket ?? ((url: string) => new WebSocket(url) as SocketLike);
    const socket = make(this.options.url);
    this.socket = socket;
    this.statusStore.set(this.attempt === 0 ? 'connecting' : 'reconnecting');
    socket.onopen = () => {
      socket.send(JSON.stringify({ type: 'auth', token: this.options.token() ?? '' }));
    };
    socket.onmessage = (message) => this.receive(message);
    socket.onerror = () => {};
    socket.onclose = (event) => {
      if (this.socket !== socket) return;
      this.socket = null;
      if (event.code === CLOSE_UNAUTHORIZED) {
        this.statusStore.set('unauthorized');
        return;
      }
      if (!this.stopped) this.schedule();
    };
  }

  private schedule(): void {
    this.statusStore.set('reconnecting');
    const delay = LiveFeed.backoff(this.attempt);
    this.attempt += 1;
    this.timer = (this.options.setTimer ?? setTimeout)(() => {
      this.timer = null;
      if (!this.stopped) this.connect();
    }, delay);
  }

  private subscribe(): void {
    this.socket?.send(
      JSON.stringify({ type: 'subscribe', session: this.session, since: this.lastId }),
    );
  }

  private receive(message: MessageEvent): void {
    let event: WsEvent;
    try {
      event = JSON.parse(String(message.data)) as WsEvent;
    } catch {
      return;
    }
    switch (event.type) {
      case 'ready':
        this.subscribe();
        return;
      case 'subscribed':
        this.attempt = 0;
        this.statusStore.set('live');
        if (this.lastId === null) this.lastId = event.last;
        break;
      case 'frame':
        this.lastId = Math.max(this.lastId ?? 0, event.frame.id);
        break;
      case 'dropped':
        this.dropped += event.n;
        break;
      default:
        break;
    }
    this.eventStore.set(event);
    for (const listener of this.listeners) listener(event);
  }
}
