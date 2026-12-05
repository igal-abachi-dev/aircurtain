SELECT 'INFO SQLite version: ' || sqlite_version();
SELECT 'INFO Journal mode: ' || journal_mode FROM pragma_journal_mode;
SELECT 'INFO Auto-vacuum: ' || auto_vacuum FROM pragma_auto_vacuum;
SELECT printf('INFO Pages: %d total, %d free, %d bytes per page', page_count, freelist_count, page_size)
FROM pragma_page_count, pragma_freelist_count, pragma_page_size;
