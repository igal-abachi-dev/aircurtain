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
