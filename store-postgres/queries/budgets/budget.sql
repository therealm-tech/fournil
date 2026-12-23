SELECT
    id,
    budget_name,
    created_at,
    updated_at,
    per_ticket_usd::text AS per_ticket,
    per_day_usd::text AS daily,
    1::bigint AS total
FROM budgets
WHERE workspace_id = $1 AND id = $2
