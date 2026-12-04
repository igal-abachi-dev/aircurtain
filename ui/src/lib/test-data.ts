// Builders for tests.
import type { FrameDetailDto, FrameRowDto, SessionDto } from './api/types';

export function session(over: Partial<SessionDto> = {}): SessionDto {
  return {
    id: 's1',
    name: 'fixture',
    mode: 'wrap',
    policy_mode: 'dev',
    down_transport: 'stdio',
    up_transport: 'stdio',
    upstream: 'fixture',
    era: 'legacy',
    protocol_version: '2025-11-25',
    client_info: null,
    server_info: null,
    pid: 42,
    live: true,
    replayable: true,
    unsafe_flags: null,
    started_at: 1,
    ended_at: null,
    exit_code: null,
    ...over,
  };
}

export function row(over: Partial<FrameRowDto> = {}): FrameRowDto {
  return {
    id: 1,
    session_id: 's1',
    seq: 1,
    ts_us: 1_700_000_000_000_000,
    direction: 'host_to_server',
    kind: 'request',
    method: 'tools/call',
    rpc_id: '1',
    name: 'query',
    status: 'allowed',
    origin: 'live',
    pair_id: null,
    latency_us: null,
    size: 10,
    ...over,
  };
}

export function detail(over: Partial<FrameDetailDto> = {}): FrameDetailDto {
  const raw =
    '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"query","arguments":{"limit":10}}}';
  return {
    frame: row(),
    raw,
    body: JSON.parse(raw),
    final: null,
    pair: null,
    findings: [],
    ...over,
  };
}
