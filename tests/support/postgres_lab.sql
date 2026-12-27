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
