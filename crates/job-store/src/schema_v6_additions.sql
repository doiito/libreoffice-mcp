CREATE TABLE llm_days (
    tenant TEXT NOT NULL, day INTEGER NOT NULL CHECK(day>=0),
    token_limit INTEGER NOT NULL CHECK(token_limit BETWEEN 1 AND 1000000000000),
    charged INTEGER NOT NULL CHECK(charged>=0), over_budget INTEGER NOT NULL CHECK(over_budget IN (0,1)),
    created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL,
    PRIMARY KEY(tenant,day)
) STRICT;
CREATE TABLE llm_jobs (
    job_id TEXT PRIMARY KEY, tenant TEXT NOT NULL, execution_digest TEXT NOT NULL,
    token_limit INTEGER NOT NULL CHECK(token_limit BETWEEN 1 AND 10000000),
    charged INTEGER NOT NULL CHECK(charged>=0), preview_only INTEGER NOT NULL CHECK(preview_only IN (0,1)),
    network_seen INTEGER NOT NULL CHECK(network_seen IN (0,1)),
    created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL,
    UNIQUE(job_id,tenant), FOREIGN KEY(job_id,tenant) REFERENCES jobs(id,tenant) ON DELETE CASCADE
) STRICT;
CREATE UNIQUE INDEX llm_attempt_identity ON attempts(job_id,attempt,token);
CREATE TABLE llm_calls (
    id TEXT PRIMARY KEY, tenant TEXT NOT NULL, job_id TEXT NOT NULL,
    job_attempt INTEGER NOT NULL, lease_token TEXT NOT NULL, owner TEXT NOT NULL,
    batch INTEGER NOT NULL CHECK(batch BETWEEN 0 AND 63), attempt INTEGER NOT NULL CHECK(attempt BETWEEN 1 AND 3),
    request_digest TEXT NOT NULL, day INTEGER NOT NULL,
    reserved INTEGER NOT NULL CHECK(reserved BETWEEN 1 AND 32768), charged INTEGER NOT NULL CHECK(charged>=0),
    state TEXT NOT NULL CHECK(state IN ('reserved','sent','settled','unknown','released')),
    input_tokens INTEGER, output_tokens INTEGER, unknown_reason TEXT,
    created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL, sent_at INTEGER,
    UNIQUE(job_id,lease_token,batch,attempt),
    FOREIGN KEY(job_id,tenant) REFERENCES llm_jobs(job_id,tenant) ON DELETE CASCADE,
    FOREIGN KEY(job_id,job_attempt,lease_token) REFERENCES attempts(job_id,attempt,token),
    FOREIGN KEY(tenant,day) REFERENCES llm_days(tenant,day),
    CHECK((state IN ('reserved','sent','unknown') AND charged=reserved AND input_tokens IS NULL AND output_tokens IS NULL)
       OR (state='released' AND charged=0 AND input_tokens IS NULL AND output_tokens IS NULL)
       OR (state='settled' AND input_tokens IS NOT NULL AND output_tokens IS NOT NULL AND input_tokens>=0 AND output_tokens>=0 AND input_tokens+output_tokens BETWEEN 1 AND 10000000 AND charged=input_tokens+output_tokens)),
    CHECK((state IN ('reserved','released') AND sent_at IS NULL) OR (state IN ('sent','settled','unknown') AND sent_at IS NOT NULL)),
    CHECK((state='unknown' AND unknown_reason IS NOT NULL AND unknown_reason IN ('timeout','transport','cancelled','interrupted','protocol','output_limit'))
       OR (state<>'unknown' AND unknown_reason IS NULL))
) STRICT;
CREATE INDEX llm_call_job ON llm_calls(job_id,state);
CREATE INDEX llm_call_day ON llm_calls(tenant,day);
