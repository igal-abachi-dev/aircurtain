-- Run this script once against a new SQLite database.
PRAGMA auto_vacuum = INCREMENTAL;
PRAGMA journal_mode = WAL;
PRAGMA foreign_keys = ON;

BEGIN IMMEDIATE;
CREATE TABLE schema_migrations (
    version INTEGER PRIMARY KEY,
    applied_at INTEGER NOT NULL
) STRICT;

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

INSERT INTO schema_migrations (version, applied_at) VALUES (1, unixepoch() * 1000000);
-- E09-S01-T01: the live feed reads findings by frame id range.
CREATE INDEX findings_frame ON findings(frame_id);

INSERT INTO schema_migrations (version, applied_at) VALUES (2, unixepoch() * 1000000);
-- Synthetic traces for browsing and query practice in DBeaver.
INSERT INTO sessions (id, name, mode, policy_mode, started_at, ended_at, exit_code)
VALUES
    ('01KBA000000000000000000001', 'Demo sandbox', 'wrap', 'dev',
     unixepoch('2026-12-04 09:15:00') * 1000000,
     unixepoch('2026-12-04 09:16:00') * 1000000, 0),
    ('01KBA000000000000000000002', 'Demo locked session', 'wrap', 'locked',
     unixepoch('2026-12-04 09:20:00') * 1000000, NULL, NULL);

WITH demo_frames(id, session_id, seq, ts_utc, method, rpc_id, name, status, payload) AS (
    VALUES
        (1, '01KBA000000000000000000001', 1, '2026-12-04 09:15:01', 'tools/list', '1', NULL, 'allowed',
         '{"jsonrpc":"2.0","id":1,"method":"tools/list"}'),
        (2, '01KBA000000000000000000001', 2, '2026-12-04 09:15:02', 'tools/call', '2', 'echo', 'allowed',
         '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"echo","arguments":{"text":"Hello from the demo"}}}'),
        (3, '01KBA000000000000000000002', 1, '2026-12-04 09:20:01', 'tools/call', '1', 'delete_item', 'denied',
         '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"delete_item","arguments":{"id":"sample-01"}}}'),
        (4, '01KBA000000000000000000002', 2, '2026-12-04 09:20:02', 'tools/call', '2', 'publish_note', 'held',
         '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"publish_note","arguments":{"title":"Sample note"}}}')
)
INSERT INTO frames (id, session_id, seq, ts_us, direction, kind, method, rpc_id, name, status, origin, size, raw)
SELECT id, session_id, seq, unixepoch(ts_utc) * 1000000, 'host_to_server', 'request',
       method, rpc_id, name, status, 'live', length(CAST(payload AS BLOB)), CAST(payload AS BLOB)
FROM demo_frames;

INSERT INTO frames_fts (rowid, method, name, body)
SELECT id, method, name, CAST(raw AS TEXT)
FROM frames
WHERE session_id IN ('01KBA000000000000000000001', '01KBA000000000000000000002');

INSERT INTO findings (id, frame_id, session_id, layer, rule, severity, action, message)
VALUES
    ('01KBA000000000000000000003', 3, '01KBA000000000000000000002', 'policy', 'demo.deny-delete',
     'high', 'denied', 'Deleting items is disabled in the demo policy.'),
    ('01KBA000000000000000000004', 4, '01KBA000000000000000000002', 'policy', 'demo.review-publish',
     'medium', 'held', 'Publishing a note requires approval in the demo policy.');

INSERT INTO holds (id, frame_id, session_id, status)
VALUES ('01KBA000000000000000000005', 4, '01KBA000000000000000000002', 'pending');

COMMIT;
