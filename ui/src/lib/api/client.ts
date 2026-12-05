// `fetch` wrapper for /api/v1 (plan §12.2): bearer token, ApiError parsing, 401 handling.
import { writable } from 'svelte/store';
import type {
  ApprovalDecisionDto,
  ApprovalListDto,
  ApiError,
  CatalogDto,
  ExplainRequestDto,
  ExplainResponseDto,
  FrameDetailDto,
  FramePageDto,
  PinRequestDto,
  PinResponseDto,
  PolicyApplyResponseDto,
  PolicyDto,
  PolicyOp,
  Preview,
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

/** A mock rule for `createMock` (plan §12.1 #3). */
export interface MockSpec {
  tool: string;
  args: { exact: unknown } | { subset: unknown };
  result: unknown;
}

/** A stored bench run (`GET /api/v1/bench/runs`); `config` and `summary` are the JSON
 *  the CLI saved. */
export interface BenchRunDto {
  id: string;
  suite: string;
  kind: 'chaos' | 'llm' | string;
  git_sha: string | null;
  seed: number;
  n: number;
  k: number;
  config: unknown;
  summary: unknown;
  started_at: number;
  ended_at: number | null;
}

/** One trial of a run. */
export interface BenchTrialDto {
  case_id: string;
  attempt: number;
  passed: boolean;
  outcome: unknown;
  latency_ms: number | null;
  faults: unknown;
  failure: string | null;
  frame_ids: unknown;
}

/** A run with its trials (`GET /api/v1/bench/runs/{id}`). */
export interface BenchRunDetailDto extends BenchRunDto {
  trials: BenchTrialDto[];
}

/** `POST /api/v1/bench/export-case`. */
export interface ExportCaseDto {
  yaml: string;
  case: { id: string; call: { tool: string; args: unknown }; expect: Record<string, boolean> };
  server: string | null;
}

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

  async delete<T>(path: string): Promise<T> {
    return this.request<T>('DELETE', path);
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
    let parsed: unknown;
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

  /** Pending approvals of live sessions, oldest first. */
  approvals(): Promise<ApprovalListDto> {
    return this.get('/api/v1/approvals');
  }

  /** Approves (optionally with edited arguments) or denies a held call. */
  decide(id: string, decision: ApprovalDecisionDto): Promise<void> {
    return this.post(`/api/v1/approvals/${encodeURIComponent(id)}`, decision);
  }

  /** Adds a mock to a live session: `{tool, args: {exact|subset}, result}`. */
  createMock(session: string, rule: MockSpec): Promise<{ id: string }> {
    return this.post(`/api/v1/sessions/${encodeURIComponent(session)}/mocks`, rule);
  }

  deleteMock(id: string): Promise<void> {
    return this.delete(`/api/v1/mocks/${encodeURIComponent(id)}`);
  }

  catalog(server: string): Promise<CatalogDto> {
    return this.get(`/api/v1/catalog/${encodeURIComponent(server)}`);
  }

  pin(request: PinRequestDto): Promise<PinResponseDto> {
    return this.post('/api/v1/lock/pin', request);
  }

  policy(): Promise<PolicyDto> {
    return this.get('/api/v1/policy');
  }

  policyPreview(ops: PolicyOp[]): Promise<Preview> {
    return this.post('/api/v1/policy/preview', { ops });
  }

  policyApply(ops: PolicyOp[], base_sha: string): Promise<PolicyApplyResponseDto> {
    return this.post('/api/v1/policy/apply', { ops, base_sha });
  }

  explain(request: ExplainRequestDto): Promise<ExplainResponseDto> {
    return this.post('/api/v1/policy/explain', request);
  }

  /** Bench runs, newest first. */
  benchRuns(limit = 50): Promise<BenchRunDto[]> {
    return this.get(`/api/v1/bench/runs?limit=${limit}`);
  }

  benchRun(id: string): Promise<BenchRunDetailDto> {
    return this.get(`/api/v1/bench/runs/${encodeURIComponent(id)}`);
  }

  /** A recorded tools/call (or its response) as a bench.yaml case. */
  exportCase(frameId: number): Promise<ExportCaseDto> {
    return this.post('/api/v1/bench/export-case', { frame_id: frameId });
  }
}

let current: string | null = null;

/** Sets the token the shared client uses. */
export function setToken(token: string | null): void {
  current = token;
}

/** The shared client. */
export const api = new ApiClient(() => current);
