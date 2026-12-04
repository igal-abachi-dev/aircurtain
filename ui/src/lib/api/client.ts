// `fetch` wrapper for /api/v1 (plan §12.2): bearer token, ApiError parsing, 401 handling.
import { writable } from 'svelte/store';
import type {
  ApiError,
  FrameDetailDto,
  FramePageDto,
  ReplayRequestDto,
  ReplayResponseDto,
  SessionDto,
} from './types';

export const EXPIRED_MESSAGE = 'token expired — reopen the UI from the terminal URL';

/** A failed API call. */
export class ApiFailure extends Error {
  constructor(
    readonly status: number,
    readonly code: string,
    message: string,
  ) {
    super(message);
    this.name = 'ApiFailure';
  }
}

/** Set when the hub rejected the token; the shell shows a banner. */
export const authProblem = writable<string | null>(null);

export type FrameSearch = Partial<
  Record<'session' | 'q' | 'method' | 'name' | 'status', string> &
    Record<'before' | 'limit', number>
>;

type Fetch = typeof fetch;

export class ApiClient {
  constructor(
    private readonly token: () => string | null,
    private readonly fetcher: Fetch = (...args) => fetch(...args),
    private readonly base = '',
  ) {}

  async get<T>(path: string): Promise<T> {
    return this.request<T>('GET', path);
  }

  async post<T>(path: string, body: unknown): Promise<T> {
    return this.request<T>('POST', path, body);
  }

  private async request<T>(method: string, path: string, body?: unknown): Promise<T> {
    const headers: Record<string, string> = { Accept: 'application/json' };
    const token = this.token();
    if (token) headers.Authorization = `Bearer ${token}`;
    if (body !== undefined) headers['Content-Type'] = 'application/json';
    let response: Response;
    try {
      response = await this.fetcher(`${this.base}${path}`, {
        method,
        headers,
        body: body === undefined ? undefined : JSON.stringify(body),
        credentials: 'omit',
        redirect: 'error',
      });
    } catch (error) {
      throw new ApiFailure(0, 'network', `the hub is unreachable (${String(error)})`);
    }
    if (response.status === 401) {
      authProblem.set(EXPIRED_MESSAGE);
      throw new ApiFailure(401, 'unauthorized', EXPIRED_MESSAGE);
    }
    const text = await response.text();
    let parsed: unknown = undefined;
    try {
      parsed = text ? JSON.parse(text) : undefined;
    } catch {
      parsed = undefined;
    }
    if (!response.ok) {
      const error = parsed as Partial<ApiError> | undefined;
      throw new ApiFailure(
        response.status,
        error?.code ?? `http_${response.status}`,
        error?.error ?? (text || response.statusText),
      );
    }
    return parsed as T;
  }

  sessions(live = false): Promise<SessionDto[]> {
    return this.get(`/api/v1/sessions${live ? '?live=true' : ''}`);
  }

  session(id: string): Promise<SessionDto> {
    return this.get(`/api/v1/sessions/${encodeURIComponent(id)}`);
  }

  frames(search: FrameSearch = {}): Promise<FramePageDto> {
    const params = new URLSearchParams();
    for (const [key, value] of Object.entries(search)) {
      if (value !== undefined && value !== '') params.set(key, String(value));
    }
    const query = params.toString();
    return this.get(`/api/v1/frames${query ? `?${query}` : ''}`);
  }

  frame(id: number): Promise<FrameDetailDto> {
    return this.get(`/api/v1/frames/${id}`);
  }

  replay(session: string, request: ReplayRequestDto): Promise<ReplayResponseDto> {
    return this.post(`/api/v1/sessions/${encodeURIComponent(session)}/replay`, request);
  }
}

let current: string | null = null;

/** Sets the token the shared client uses. */
export function setToken(token: string | null): void {
  current = token;
}

/** The shared client. */
export const api = new ApiClient(() => current);
