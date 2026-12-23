SELECT
    profiles.id,
    profiles.profile_name,
    profiles.attempts,
    profiles.budget_id,
    profiles.created_at,
    profiles.updated_at,
    budgets.budget_name,
    budgets.per_ticket_usd::text AS per_ticket,
    budgets.per_day_usd::text AS daily,
    count(*) OVER () AS total
FROM profiles
LEFT JOIN budgets
    ON
        profiles.workspace_id = budgets.workspace_id
        AND profiles.budget_id = budgets.id
WHERE profiles.workspace_id = $1 AND profiles.profile_name IS NOT NULL
ORDER BY profiles.profile_name
LIMIT $2 OFFSET $3
