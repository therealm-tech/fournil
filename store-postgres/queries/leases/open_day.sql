INSERT INTO gateway_days (budget_id, budget_day, limit_usd, spent_usd)
VALUES ($1, $2::date, $3::numeric, $4::numeric)
ON CONFLICT (budget_id, budget_day) DO UPDATE SET
    limit_usd = excluded.limit_usd,
    spent_usd = greatest(gateway_days.spent_usd, excluded.spent_usd)
