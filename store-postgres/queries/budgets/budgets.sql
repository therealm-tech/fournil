SELECT
    id,
    budget_name,
    created_at,
    updated_at,
    per_ticket_usd::text AS per_ticket,
    per_day_usd::text AS daily,
    count(*) OVER () AS total
FROM budgets
WHERE workspace_id = $1
ORDER BY budget_name
LIMIT $2 OFFSET $3
