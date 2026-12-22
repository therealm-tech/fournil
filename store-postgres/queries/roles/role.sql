-- The role, when it exists: why it can do more than what fournil grants it, if it can, and the
-- database `fournil migrate` created it for. A member of the role that inherits it or sets it
-- reaches its tables too; the owner, which created it, may be one.
SELECT
    CASE
        WHEN r.rolsuper THEN 'is a superuser'
        WHEN r.rolcreaterole THEN 'has CREATEROLE'
        WHEN r.rolcreatedb THEN 'has CREATEDB'
        WHEN r.rolreplication THEN 'has REPLICATION'
        WHEN r.rolbypassrls THEN 'has BYPASSRLS'
        WHEN EXISTS (
            SELECT 1 FROM pg_auth_members AS m
            WHERE m.member = r.oid
        ) THEN 'is a member of another role'
        WHEN EXISTS (
            SELECT 1 FROM pg_auth_members AS m
            WHERE
                m.roleid = r.oid
                AND m.member <> (
                    SELECT o.oid FROM pg_roles AS o
                    WHERE o.rolname = current_user
                )
                AND (m.inherit_option OR m.set_option)
        ) THEN 'has a member other than the owner'
        WHEN EXISTS (
            SELECT 1 FROM pg_shdepend AS d
            WHERE
                d.refclassid = 'pg_authid'::regclass
                AND d.refobjid = r.oid
                AND d.deptype = 'o'
        ) THEN 'owns a database or an object of one'
        WHEN has_database_privilege(r.oid, current_database(), 'CREATE')
            THEN 'may create schemas in the database'
        WHEN has_schema_privilege(r.oid, 'public', 'CREATE')
            THEN 'may create objects in the schema public'
    END AS privileged,
    shobj_description(r.oid, 'pg_authid') AS role_comment
FROM pg_roles AS r
WHERE r.rolname = $1
