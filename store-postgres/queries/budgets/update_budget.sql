UPDATE budgets
SET
    budget_name = $3,
    per_ticket_usd = $4::numeric,
    per_day_usd = $5::numeric,
    updated_at = now()
WHERE workspace_id = $1 AND id = $2
