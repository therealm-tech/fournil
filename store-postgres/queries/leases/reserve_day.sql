UPDATE gateway_days SET reserved_usd = reserved_usd + $3::numeric
WHERE
    budget_id = $1
    AND budget_day = $2::date
    AND spent_usd + reserved_usd < limit_usd
