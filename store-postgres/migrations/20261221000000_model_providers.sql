-- Model providers: the credentials a workspace's runs reach models with, sealed under a key
-- that never enters the database, and the models an OpenAI-compatible endpoint declares.
-- Then the workspace's defaults and its profiles: the model of each role and a budget, the
-- defaults being the row with no name.

CREATE TABLE model_providers (
    id uuid PRIMARY KEY,
    workspace_id uuid NOT NULL REFERENCES workspaces ON DELETE CASCADE,
    display_name text NOT NULL,
    provider_kind text NOT NULL CHECK (
        provider_kind IN ('anthropic_api_key', 'claude_subscription', 'openai_compatible')
    ),
    base_url text,
    nonce bytea,
    ciphertext bytea,
    created_by uuid REFERENCES users ON DELETE SET NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT model_providers_name UNIQUE (workspace_id, display_name),
    UNIQUE (workspace_id, id),
    CHECK ((nonce IS NULL) = (ciphertext IS NULL)),
    CHECK ((provider_kind = 'openai_compatible') = (base_url IS NOT NULL)),
    CHECK (provider_kind = 'openai_compatible' OR ciphertext IS NOT NULL)
);

-- Prices in US dollars per million tokens; none when unknown.
CREATE TABLE provider_models (
    provider_id uuid NOT NULL REFERENCES model_providers ON DELETE CASCADE,
    model_id text NOT NULL,
    input_usd_per_mtok numeric CHECK (input_usd_per_mtok >= 0),
    output_usd_per_mtok numeric CHECK (output_usd_per_mtok >= 0),
    PRIMARY KEY (provider_id, model_id)
);

-- Amounts in the budget's unit: dollars, or whole tokens.
CREATE TABLE profiles (
    id uuid PRIMARY KEY,
    workspace_id uuid NOT NULL REFERENCES workspaces ON DELETE CASCADE,
    profile_name text,
    budget_unit text NOT NULL CHECK (budget_unit IN ('usd', 'tokens')),
    per_ticket numeric NOT NULL CHECK (per_ticket >= 0),
    attempts integer NOT NULL CHECK (attempts > 0),
    daily numeric CHECK (daily >= 0),
    per_milestone numeric CHECK (per_milestone >= 0),
    per_release numeric CHECK (per_release >= 0),
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT profiles_name UNIQUE (workspace_id, profile_name),
    UNIQUE (workspace_id, id),
    CHECK ((profile_name IS NULL) = (per_release IS NOT NULL)),
    CHECK (
        budget_unit = 'usd'
        OR (
            per_ticket = trunc(per_ticket)
            AND (daily = trunc(daily)) IS NOT FALSE
            AND (per_milestone = trunc(per_milestone)) IS NOT FALSE
            AND (per_release = trunc(per_release)) IS NOT FALSE
        )
    )
);

CREATE UNIQUE INDEX profiles_defaults ON profiles (workspace_id) WHERE profile_name IS NULL;

-- A profile and its providers are of one workspace. The provider's key is checked at commit:
-- deleting a workspace cascades to its providers and, through its profiles, to the models
-- that use them, in an order PostgreSQL does not set.
CREATE TABLE profile_models (
    workspace_id uuid NOT NULL,
    profile_id uuid NOT NULL,
    model_role text NOT NULL CHECK (
        model_role IN ('spec_check', 'author', 'reviewer', 'releaser')
    ),
    provider_id uuid NOT NULL,
    model_id text NOT NULL,
    PRIMARY KEY (profile_id, model_role),
    FOREIGN KEY (workspace_id, profile_id) REFERENCES profiles (
        workspace_id, id
    ) ON DELETE CASCADE,
    CONSTRAINT profile_models_provider FOREIGN KEY (
        workspace_id, provider_id
    ) REFERENCES model_providers (workspace_id, id) DEFERRABLE INITIALLY DEFERRED
);

CREATE INDEX profile_models_by_provider ON profile_models (workspace_id, provider_id);
