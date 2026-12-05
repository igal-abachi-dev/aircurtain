-- E11-EN03-T01: what a hold waits on, for the approvals list and its countdown.
ALTER TABLE holds ADD COLUMN created_at INTEGER;
ALTER TABLE holds ADD COLUMN expires_at INTEGER;
ALTER TABLE holds ADD COLUMN detail TEXT;
CREATE INDEX holds_status ON holds(status);
