-- What the runs counted in one named budget spend together in a day, UTC, whichever profile
-- they started from. `'Infinity'` and `'NaN'` are both refused: either would lift the limit.
CREATE TABLE gateway_days (
    budget_id uuid NOT NULL,
    budget_day date NOT NULL,
    limit_usd numeric NOT NULL CHECK (limit_usd >= 0 AND limit_usd < 'Infinity'),
    spent_usd numeric NOT NULL CHECK (spent_usd >= 0 AND spent_usd < 'Infinity'),
    reserved_usd numeric NOT NULL DEFAULT 0 CHECK (
        reserved_usd >= 0 AND reserved_usd < 'Infinity'
    ),
    PRIMARY KEY (budget_id, budget_day)
);

-- A run in flight: what its token may call, what it may spend, and its provider's credential,
-- sealed to the gateway's public key. A cost is null when the model has no price.
CREATE TABLE gateway_leases (
    run_id text PRIMARY KEY,
    token_digest bytea NOT NULL UNIQUE CHECK (octet_length(token_digest) = 32),
    provider_kind text NOT NULL CHECK (
        provider_kind IN ('anthropic_api_key', 'claude_subscription', 'openai_compatible')
    ),
    base_url text,
    model_name text NOT NULL,
    prices jsonb,
    recipient bytea,
    encapsulated_key bytea,
    ciphertext bytea,
    budget_usd numeric CHECK (budget_usd >= 0 AND budget_usd < 'Infinity'),
    budget_id uuid,
    budget_day date,
    used_tokens bigint NOT NULL DEFAULT 0 CHECK (used_tokens >= 0),
    used_usd numeric CHECK (used_usd >= 0 AND used_usd < 'Infinity'),
    reserved_tokens bigint NOT NULL DEFAULT 0 CHECK (reserved_tokens >= 0),
    reserved_usd numeric CHECK (reserved_usd >= 0 AND reserved_usd < 'Infinity'),
    calls integer NOT NULL DEFAULT 0 CHECK (calls >= 0),
    opened_at timestamptz NOT NULL DEFAULT now(),
    closed_at timestamptz,
    CONSTRAINT gateway_leases_day FOREIGN KEY (budget_id, budget_day) REFERENCES gateway_days (
        budget_id, budget_day
    ),
    CHECK ((budget_id IS NULL) = (budget_day IS NULL)),
    CHECK (budget_id IS NULL OR used_usd IS NOT NULL),
    CHECK ((prices IS NULL) = (used_usd IS NULL)),
    CHECK ((used_usd IS NULL) = (reserved_usd IS NULL)),
    CHECK ((provider_kind = 'openai_compatible') = (base_url IS NOT NULL)),
    CHECK ((ciphertext IS NULL) = (recipient IS NULL)),
    CHECK ((ciphertext IS NULL) = (encapsulated_key IS NULL)),
    CHECK (provider_kind = 'openai_compatible' OR ciphertext IS NOT NULL)
);

CREATE INDEX gateway_leases_by_day ON gateway_leases (budget_id, budget_day);

-- A call in flight, which its replica renews: once it expires, any replica bills the run what
-- the call still reserves.
CREATE TABLE gateway_calls (
    id uuid PRIMARY KEY,
    run_id text NOT NULL REFERENCES gateway_leases ON DELETE CASCADE,
    replica_id uuid NOT NULL,
    used_tokens bigint NOT NULL DEFAULT 0,
    used_usd numeric,
    reserved_tokens bigint NOT NULL DEFAULT 0,
    reserved_usd numeric,
    expires_at timestamptz NOT NULL
);

CREATE INDEX gateway_calls_by_run ON gateway_calls (run_id);
CREATE INDEX gateway_calls_by_expiry ON gateway_calls (expires_at);
