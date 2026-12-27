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
