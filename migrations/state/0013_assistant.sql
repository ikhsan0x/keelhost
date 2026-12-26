-- The assistant (ADR-0025): checks, questions and the plans they propose.

CREATE TABLE assistant_runs (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    -- NULL for a check without the AI.
    question    TEXT CHECK (question IS NULL OR length(question) <= 2000),
    -- NULL when it is about the whole server. The app may be gone by now.
    app_slug    TEXT,
    state       TEXT NOT NULL CHECK (state IN ('running', 'done', 'failed')),
    -- What the runbooks found (kh_ai::Report).
    report_json TEXT,
    answer      TEXT,
    error       TEXT CHECK (error IS NULL OR length(error) <= 4096),
    -- The model that answered.
    model       TEXT,
    created_at  INTEGER NOT NULL,
    finished_at INTEGER
) STRICT;

-- One at a time: a run reads a lot, and a question costs money.
CREATE UNIQUE INDEX assistant_runs_one_running
    ON assistant_runs(state) WHERE state = 'running';

CREATE TABLE assistant_plans (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    run_id        INTEGER NOT NULL REFERENCES assistant_runs(id) ON DELETE CASCADE,
    -- Who proposed it: a runbook or the AI.
    origin        TEXT NOT NULL CHECK (origin IN ('runbook', 'ai')),
    -- Which finding of the report it belongs to, for a runbook's plan.
    finding       INTEGER,
    -- kh_core::Plan. Never changed once it is here.
    plan_json     TEXT NOT NULL,
    plan_hash     TEXT NOT NULL,
    state         TEXT NOT NULL CHECK (state IN ('proposed', 'running', 'succeeded', 'failed', 'dismissed')),
    -- kh_policy::Approval, bound to the hash, the user and the time.
    approval_json TEXT,
    approved_by   TEXT,
    started_at    INTEGER,
    -- The step under way or next, and its job.
    step          INTEGER NOT NULL DEFAULT 0,
    job_id        INTEGER,
    error         TEXT CHECK (error IS NULL OR length(error) <= 4096),
    created_at    INTEGER NOT NULL,
    updated_at    INTEGER NOT NULL,
    CHECK (state NOT IN ('running', 'succeeded', 'failed') OR approval_json IS NOT NULL)
) STRICT;

CREATE INDEX assistant_plans_by_run ON assistant_plans(run_id);

-- Tokens per day (UTC, days since 1970), for the daily limit. Kept apart
-- from the runs, which are deleted after a while.
CREATE TABLE assistant_usage (
    day    INTEGER PRIMARY KEY,
    tokens INTEGER NOT NULL
) STRICT;
