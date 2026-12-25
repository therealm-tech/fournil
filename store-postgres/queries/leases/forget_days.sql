DELETE FROM gateway_days
WHERE
    budget_day < (now() AT TIME ZONE 'UTC')::date - 1
    AND NOT EXISTS (
        SELECT 1 FROM gateway_leases
        WHERE
            gateway_leases.budget_id = gateway_days.budget_id
            AND gateway_leases.budget_day = gateway_days.budget_day
    )
