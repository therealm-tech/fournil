INSERT INTO budgets (id, workspace_id, budget_name, per_ticket_usd, per_day_usd)
VALUES ($1, $2, $3, $4::numeric, $5::numeric)
