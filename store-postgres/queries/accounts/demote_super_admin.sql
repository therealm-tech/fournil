UPDATE users
SET instance_role = NULL
WHERE instance_role = 'super_admin' AND lower(email) <> lower($1)
