-- A budget covers a ticket's runs: each ticket, and each day. Dropping a column drops every
-- check that reads it, so the one on whole tokens is stated again for the amounts that stay.
ALTER TABLE profiles
DROP COLUMN per_milestone,
DROP COLUMN per_release,
ADD CONSTRAINT profiles_whole_tokens CHECK (
    budget_unit = 'usd'
    OR (per_ticket = trunc(per_ticket) AND (daily = trunc(daily)) IS NOT FALSE)
);

DELETE FROM profile_models
WHERE model_role = 'releaser';

ALTER TABLE profile_models
DROP CONSTRAINT profile_models_model_role_check,
ADD CONSTRAINT profile_models_model_role_check CHECK (
    model_role IN ('spec_check', 'author', 'reviewer')
);
