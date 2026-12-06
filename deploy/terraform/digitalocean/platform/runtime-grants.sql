-- Run as swarm_migration on the dedicated swarm database before migrations.
ALTER DEFAULT PRIVILEGES IN SCHEMA public
    GRANT SELECT, INSERT, UPDATE, DELETE ON TABLES TO swarm_runtime;
