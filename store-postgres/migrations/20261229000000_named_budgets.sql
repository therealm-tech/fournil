-- A budget is an object of its own, in dollars, that the defaults and any number of profiles
-- pick. An amount left null sets no limit.
CREATE TABLE budgets (
    id uuid PRIMARY KEY,
    workspace_id uuid NOT NULL REFERENCES workspaces ON DELETE CASCADE,
    budget_name text NOT NULL,
    per_ticket_usd numeric CHECK (per_ticket_usd >= 0),
    per_day_usd numeric CHECK (per_day_usd >= 0),
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT budgets_name UNIQUE (workspace_id, budget_name),
    UNIQUE (workspace_id, id),
    CHECK (per_ticket_usd IS NOT NULL OR per_day_usd IS NOT NULL)
);

-- Each profile counted its own dollars: it keeps them in a budget of its own, under its name.
-- A budget in tokens has no amount in dollars, so its profile is left with none.
INSERT INTO budgets (id, workspace_id, budget_name, per_ticket_usd, per_day_usd)
SELECT
    gen_random_uuid() AS id,
    workspace_id,
    coalesce(profile_name, 'defaults') AS budget_name,
    per_ticket AS per_ticket_usd,
    daily AS per_day_usd
FROM profiles
WHERE budget_unit = 'usd';

ALTER TABLE profiles ADD COLUMN budget_id uuid;

UPDATE profiles
SET budget_id = budgets.id
FROM budgets
WHERE
    budgets.workspace_id = profiles.workspace_id
    AND budgets.budget_name = coalesce(profiles.profile_name, 'defaults');

-- The budget's key is checked at commit, as a model's provider is: deleting a workspace cascades
-- to its budgets and to the profiles that pick them, in an order PostgreSQL does not set.
ALTER TABLE profiles
DROP COLUMN budget_unit,
DROP COLUMN per_ticket,
DROP COLUMN daily,
ALTER COLUMN attempts SET DEFAULT 4,
ADD CONSTRAINT profiles_budget FOREIGN KEY (workspace_id, budget_id) REFERENCES budgets (
    workspace_id, id
) DEFERRABLE INITIALLY DEFERRED;

CREATE INDEX profiles_by_budget ON profiles (workspace_id, budget_id);
