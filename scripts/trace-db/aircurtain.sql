-- Required objects from the ac-store migrations.
WITH required(type, name) AS (
    VALUES ('table', 'schema_migrations'), ('table', 'sessions'), ('table', 'frames'),
           ('table', 'frames_fts'), ('table', 'findings'), ('table', 'holds'),
           ('table', 'catalog_snapshots'), ('table', 'server_logs'),
           ('table', 'bench_runs'), ('table', 'bench_trials'),
           ('index', 'frames_session_seq'), ('index', 'frames_method')
)
SELECT CASE
    WHEN count(*) = 0 THEN 'OK Required trace tables and indexes'
    ELSE 'FAIL Missing trace schema objects: ' || group_concat(required.name, ', ')
END
FROM required LEFT JOIN sqlite_schema USING (type, name)
WHERE sqlite_schema.name IS NULL;

SELECT CASE
    WHEN count(*) = 0 OR min(version) <> 1 OR max(version) <> count(*)
        THEN 'FAIL Trace migration history is empty or has gaps'
    WHEN max(version) = 1 THEN 'WARN Trace schema is at migration 1 (this checkout expects 2)'
    WHEN max(version) > 2 THEN printf('WARN Trace schema migration %d is newer than this script expects (2)', max(version))
    ELSE 'OK Trace schema migration 2'
END
FROM schema_migrations;

SELECT 'FAIL Missing findings_frame index for migration 2'
WHERE EXISTS (SELECT 1 FROM schema_migrations WHERE version = 2)
  AND NOT EXISTS (SELECT 1 FROM sqlite_schema WHERE type = 'index' AND name = 'findings_frame');

SELECT 'WARN Trace database journal mode is expected to be WAL'
FROM pragma_journal_mode
WHERE journal_mode <> 'wal';

SELECT 'WARN Trace database auto-vacuum is expected to be incremental (2)'
FROM pragma_auto_vacuum
WHERE auto_vacuum <> 2;

SELECT 'INFO Sessions: ' || count(*) FROM sessions;
SELECT 'INFO Frames: ' || count(*) FROM frames;
SELECT 'INFO Findings: ' || count(*) FROM findings;
SELECT 'OK Frame full-text search query ran (tools probe: ' ||
       CASE WHEN EXISTS (SELECT 1 FROM frames_fts WHERE frames_fts MATCH 'tools')
            THEN 'match)' ELSE 'no match)' END;
