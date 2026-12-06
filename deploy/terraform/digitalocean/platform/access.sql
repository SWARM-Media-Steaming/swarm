-- Run as the managed database administrator while connected to the dedicated
-- swarm database, before running migrations as swarm_migration.
REVOKE CONNECT, TEMPORARY ON DATABASE swarm FROM PUBLIC;
GRANT CONNECT ON DATABASE swarm TO swarm_migration, swarm_runtime;
REVOKE CREATE ON SCHEMA public FROM PUBLIC;
GRANT USAGE, CREATE ON SCHEMA public TO swarm_migration;
GRANT USAGE ON SCHEMA public TO swarm_runtime;

