UPDATE gateway_calls SET
    reserved_tokens = reserved_tokens + $2,
    reserved_usd = reserved_usd + $3::numeric
WHERE id = $1
