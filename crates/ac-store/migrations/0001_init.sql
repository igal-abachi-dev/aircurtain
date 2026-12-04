-- Migration 1: the schema of plan §13, verbatim (schema_migrations is created by the
-- migrator before any migration runs).
CREATE TABLE sessions (
  id TEXT PRIMARY KEY,                       -- ULID
  name TEXT, mode TEXT NOT NULL,             -- wrap|bridge|proxy|bench
  policy_mode TEXT NOT NULL,                 -- dev|policy|locked|monitor (§9.3.0)
  down_transport TEXT, up_transport TEXT, upstream TEXT,             -- redacted cmd / url
  era TEXT, protocol_version TEXT, client_info TEXT, server_info TEXT, -- JSON text
  pid INTEGER, control_addr TEXT, control_token TEXT,
  unsafe_flags TEXT, started_at INTEGER NOT NULL, ended_at INTEGER, exit_code INTEGER
) STRICT;
CREATE TABLE frames (
  id INTEGER PRIMARY KEY,                    -- monotonic; DbTail cursor
  session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
  seq INTEGER NOT NULL, ts_us INTEGER NOT NULL,
  direction TEXT NOT NULL, kind TEXT NOT NULL,
  method TEXT, rpc_id TEXT, name TEXT,       -- tool/prompt/uri
  status TEXT NOT NULL,                      -- allowed|mutated|denied|held|mocked|synthetic|dropped
  origin TEXT NOT NULL,                      -- live|replay|bench|mock|refresh
  pair_id INTEGER,                           -- request <-> response link
  latency_us INTEGER, size INTEGER NOT NULL,
  raw BLOB NOT NULL,                         -- redacted; truncated above the store cap, with a marker
  final BLOB,                                -- if mutated
  headers TEXT                               -- redacted JSON (HTTP only)
) STRICT;
CREATE INDEX frames_session_seq ON frames(session_id, seq);
CREATE INDEX frames_method ON frames(method, name);
CREATE VIRTUAL TABLE frames_fts USING fts5(method, name, body,
  content='', contentless_delete=1, tokenize='unicode61');   -- not STRICT (virtual table)
CREATE TABLE findings (
  id TEXT PRIMARY KEY, frame_id INTEGER REFERENCES frames(id) ON DELETE CASCADE,
  session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
  layer TEXT NOT NULL, rule TEXT NOT NULL, severity TEXT NOT NULL, action TEXT NOT NULL,
  message TEXT NOT NULL, detail TEXT
) STRICT;
CREATE TABLE catalog_snapshots (
  id INTEGER PRIMARY KEY, server TEXT NOT NULL, kind TEXT NOT NULL, item TEXT NOT NULL,
  sha256 TEXT NOT NULL, canonical TEXT NOT NULL, first_seen INTEGER NOT NULL, last_seen INTEGER NOT NULL,
  UNIQUE(server, kind, item, sha256)
) STRICT;
CREATE TABLE holds (
  id TEXT PRIMARY KEY, frame_id INTEGER REFERENCES frames(id) ON DELETE CASCADE,
  session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
  status TEXT NOT NULL, decided_by TEXT, decided_at INTEGER, edited_args TEXT
) STRICT;
CREATE TABLE server_logs (
  id INTEGER PRIMARY KEY, session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
  ts_us INTEGER NOT NULL, line TEXT NOT NULL
) STRICT;
CREATE TABLE bench_runs (
  id TEXT PRIMARY KEY, suite TEXT NOT NULL, kind TEXT NOT NULL, git_sha TEXT, seed INTEGER NOT NULL,
  n INTEGER NOT NULL, k INTEGER NOT NULL, config TEXT NOT NULL, summary TEXT,
  started_at INTEGER NOT NULL, ended_at INTEGER
) STRICT;
CREATE TABLE bench_trials (
  id INTEGER PRIMARY KEY, run_id TEXT NOT NULL REFERENCES bench_runs(id) ON DELETE CASCADE,
  case_id TEXT NOT NULL, attempt INTEGER NOT NULL, passed INTEGER NOT NULL, outcome TEXT NOT NULL,
  latency_us INTEGER, faults TEXT, failure TEXT, frame_ids TEXT
) STRICT;
