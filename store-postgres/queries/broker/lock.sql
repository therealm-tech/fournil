SELECT pg_try_advisory_xact_lock(hashtext('fournil_broker'), hashtext($1))
