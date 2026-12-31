-- Plans that an AI proposed over MCP (ADR-0036). Which token it was, by
-- public id and name; the token itself may be gone by the time the owner
-- looks. Both are NULL for runs of the assistant in the panel.

ALTER TABLE assistant_runs ADD COLUMN token_id TEXT;
ALTER TABLE assistant_runs ADD COLUMN token_name TEXT;
