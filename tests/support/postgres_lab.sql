-- Synthetic test roles and databases for a disposable CI service.
REVOKE CONNECT ON DATABASE postgres, template1 FROM PUBLIC;
CREATE ROLE tenancy_a_user LOGIN PASSWORD 'fixture-a';
CREATE ROLE tenancy_b_user LOGIN PASSWORD 'fixture-b';
CREATE DATABASE tenancy_a;
CREATE DATABASE tenancy_b;
REVOKE CONNECT ON DATABASE tenancy_a, tenancy_b FROM PUBLIC;
GRANT CONNECT ON DATABASE tenancy_a TO tenancy_a_user;
GRANT CONNECT ON DATABASE tenancy_b TO tenancy_b_user;

\connect tenancy_a
CREATE TABLE records (id bigint PRIMARY KEY, marker text NOT NULL);
INSERT INTO records VALUES (1, 'A');
GRANT SELECT, UPDATE ON records TO tenancy_a_user;

\connect tenancy_b
CREATE TABLE records (id bigint PRIMARY KEY, marker text NOT NULL);
INSERT INTO records VALUES (1, 'B');
GRANT SELECT, UPDATE ON records TO tenancy_b_user;

-- Phase 3b candidate: shared table, separate unprivileged login roles.
\connect postgres
CREATE ROLE shared_a_user LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS PASSWORD 'shared-fixture-a';
CREATE ROLE shared_b_user LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS PASSWORD 'shared-fixture-b';
CREATE DATABASE tenancy_shared;
REVOKE CONNECT, TEMPORARY ON DATABASE tenancy_shared FROM PUBLIC;
GRANT CONNECT ON DATABASE tenancy_shared TO shared_a_user, shared_b_user;

\connect tenancy_shared
REVOKE CREATE ON SCHEMA public FROM PUBLIC;
CREATE TABLE shared_records (
    tenant_role text NOT NULL,
    id bigint NOT NULL,
    marker text NOT NULL,
    PRIMARY KEY (tenant_role, id)
);
INSERT INTO shared_records VALUES ('shared_a_user', 1, 'A'), ('shared_b_user', 1, 'B');
ALTER TABLE shared_records ENABLE ROW LEVEL SECURITY;
ALTER TABLE shared_records FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant_rows ON shared_records FOR ALL TO shared_a_user, shared_b_user
    USING (
        tenant_role = session_user::text
        AND current_user = session_user
        AND tenant_role = current_setting('tenancy.tenant_role', true)
    )
    WITH CHECK (
        tenant_role = session_user::text
        AND current_user = session_user
        AND tenant_role = current_setting('tenancy.tenant_role', true)
    );
GRANT SELECT, INSERT, UPDATE, DELETE ON shared_records TO shared_a_user, shared_b_user;

-- Negative controls: enabled RLS without policy, and missing RLS entirely.
CREATE TABLE missing_policy (LIKE shared_records INCLUDING ALL);
INSERT INTO missing_policy VALUES ('shared_a_user', 1, 'must not be exposed');
ALTER TABLE missing_policy ENABLE ROW LEVEL SECURITY;
ALTER TABLE missing_policy FORCE ROW LEVEL SECURITY;
GRANT SELECT ON missing_policy TO shared_a_user, shared_b_user;

CREATE TABLE missing_rls (LIKE shared_records INCLUDING ALL);
INSERT INTO missing_rls VALUES ('shared_b_user', 1, 'unchecked');
GRANT SELECT ON missing_rls TO shared_b_user;

-- Phase 3b declared model fixtures. The integration test installs the generated
-- policies as the synthetic fixture administrator, before runtime access.
CREATE TABLE shared_parents (
    account_role text NOT NULL,
    id bigint NOT NULL,
    name text NOT NULL,
    marker text NOT NULL,
    PRIMARY KEY (account_role, id),
    UNIQUE (account_role, name)
);
CREATE TABLE shared_children (
    scope_role text NOT NULL,
    id bigint NOT NULL,
    parent_id bigint NOT NULL,
    marker text NOT NULL,
    PRIMARY KEY (scope_role, id),
    FOREIGN KEY (scope_role, parent_id) REFERENCES shared_parents (account_role, id)
);
CREATE TABLE shared_broken_children (
    scope_role text NOT NULL,
    id bigint NOT NULL,
    parent_id bigint NOT NULL,
    marker text NOT NULL,
    PRIMARY KEY (scope_role, id)
);
CREATE TABLE shared_unpoliced (
    account_role text NOT NULL,
    id bigint NOT NULL,
    marker text NOT NULL,
    PRIMARY KEY (account_role, id)
);
CREATE TABLE shared_global (
    id bigint PRIMARY KEY,
    marker text NOT NULL
);
INSERT INTO shared_global VALUES (1, 'public lookup');
ALTER TABLE shared_parents ENABLE ROW LEVEL SECURITY;
ALTER TABLE shared_parents FORCE ROW LEVEL SECURITY;
ALTER TABLE shared_children ENABLE ROW LEVEL SECURITY;
ALTER TABLE shared_children FORCE ROW LEVEL SECURITY;
ALTER TABLE shared_broken_children ENABLE ROW LEVEL SECURITY;
ALTER TABLE shared_broken_children FORCE ROW LEVEL SECURITY;
ALTER TABLE shared_unpoliced ENABLE ROW LEVEL SECURITY;
ALTER TABLE shared_unpoliced FORCE ROW LEVEL SECURITY;
GRANT SELECT, INSERT, UPDATE, DELETE ON shared_parents, shared_children,
    shared_broken_children, shared_unpoliced TO shared_a_user, shared_b_user;
GRANT SELECT ON shared_global TO shared_a_user, shared_b_user;
\connect postgres
CREATE ROLE schema_a_user LOGIN PASSWORD 'fixture-schema-a';
CREATE ROLE schema_b_user LOGIN PASSWORD 'fixture-schema-b';
CREATE DATABASE tenancy_schemas;
REVOKE ALL ON DATABASE tenancy_schemas FROM PUBLIC;
GRANT CONNECT ON DATABASE tenancy_schemas TO schema_a_user, schema_b_user;

\connect tenancy_schemas
REVOKE ALL ON SCHEMA public FROM PUBLIC;
CREATE SCHEMA tenant_a;
CREATE SCHEMA tenant_b;
GRANT USAGE ON SCHEMA tenant_a TO schema_a_user;
GRANT USAGE ON SCHEMA tenant_b TO schema_b_user;
CREATE TABLE tenant_a.records (id bigint PRIMARY KEY, marker text NOT NULL);
CREATE TABLE tenant_b.records (id bigint PRIMARY KEY, marker text NOT NULL);
INSERT INTO tenant_a.records VALUES (1, 'schema-A');
INSERT INTO tenant_b.records VALUES (1, 'schema-B');
GRANT SELECT, UPDATE ON tenant_a.records TO schema_a_user;
GRANT SELECT, UPDATE ON tenant_b.records TO schema_b_user;

-- Simulate drift on the checked-out physical session without adding a public
-- raw SQL escape hatch to the catalog.
CREATE VIEW tenant_a.drift AS
SELECT 1::bigint AS id, pg_backend_pid() AS pid,
       set_config('search_path', 'tenant_b', false) AS marker;
CREATE VIEW tenant_a.backend AS SELECT 1::bigint AS id, pg_backend_pid() AS pid;
GRANT SELECT ON tenant_a.drift, tenant_a.backend TO schema_a_user;

-- Independent writer/standby routing fixture.
\connect postgres
CREATE ROLE replica_a LOGIN PASSWORD 'fixture-replica-a';
CREATE ROLE replica_b LOGIN PASSWORD 'fixture-replica-b';
CREATE DATABASE replica_tenant_a;
CREATE DATABASE replica_tenant_b;
REVOKE ALL ON DATABASE replica_tenant_a, replica_tenant_b FROM PUBLIC;
GRANT CONNECT ON DATABASE replica_tenant_a TO replica_a;
GRANT CONNECT ON DATABASE replica_tenant_b TO replica_b;

\connect replica_tenant_a
CREATE TABLE records (id BIGINT PRIMARY KEY, marker TEXT NOT NULL);
INSERT INTO records VALUES (1, 'A');
CREATE VIEW routing AS SELECT 1::bigint AS id, pg_is_in_recovery() AS standby;
GRANT SELECT, UPDATE ON records TO replica_a;
GRANT SELECT ON routing TO replica_a;

\connect replica_tenant_b
CREATE TABLE records (id BIGINT PRIMARY KEY, marker TEXT NOT NULL);
INSERT INTO records VALUES (1, 'B');
CREATE VIEW routing AS SELECT 1::bigint AS id, pg_is_in_recovery() AS standby;
GRANT SELECT, UPDATE ON records TO replica_b;
GRANT SELECT ON routing TO replica_b;

\connect postgres
CREATE ROLE tls_a LOGIN PASSWORD 'fixture-tls-a';
CREATE ROLE tls_b LOGIN PASSWORD 'fixture-tls-b';
CREATE DATABASE tls_tenant_a;
CREATE DATABASE tls_tenant_b;
REVOKE ALL ON DATABASE tls_tenant_a, tls_tenant_b FROM PUBLIC;
GRANT CONNECT ON DATABASE tls_tenant_a TO tls_a;
GRANT CONNECT ON DATABASE tls_tenant_b TO tls_b;

\connect tls_tenant_a
CREATE TABLE records (id BIGINT PRIMARY KEY, marker TEXT NOT NULL);
INSERT INTO records VALUES (1, 'tls-A');
GRANT SELECT ON records TO tls_a;

\connect tls_tenant_b
CREATE TABLE records (id BIGINT PRIMARY KEY, marker TEXT NOT NULL);
INSERT INTO records VALUES (1, 'tls-B');
GRANT SELECT ON records TO tls_b;

\connect postgres
CREATE ROLE spread_a LOGIN PASSWORD 'fixture-spread-a';
CREATE ROLE spread_b LOGIN PASSWORD 'fixture-spread-b';
CREATE DATABASE spread_tenant_a;
CREATE DATABASE spread_tenant_b;
REVOKE ALL ON DATABASE spread_tenant_a, spread_tenant_b FROM PUBLIC;
GRANT CONNECT ON DATABASE spread_tenant_a TO spread_a;
GRANT CONNECT ON DATABASE spread_tenant_b TO spread_b;

\connect spread_tenant_a
CREATE TABLE records (id BIGINT PRIMARY KEY, marker TEXT NOT NULL);
INSERT INTO records VALUES (1, 'A');
GRANT SELECT, UPDATE ON records TO spread_a;

\connect spread_tenant_b
CREATE TABLE records (id BIGINT PRIMARY KEY, marker TEXT NOT NULL);
INSERT INTO records VALUES (1, 'B');
GRANT SELECT, UPDATE ON records TO spread_b;
