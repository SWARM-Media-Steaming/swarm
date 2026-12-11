# Dedicated SWARM PostgreSQL

This independent root describes a SWARM DigitalOcean project and a small
single-node Managed PostgreSQL cluster in NYC1, the region of the existing
SWARM compute. It uses the same VPC and restricts trusted sources to the
named DOKS cluster. Confirm the managed backup policy and available restore
points before onboarding production data.

Provisioning is a separate, billable operation. Obtain authorization and review
the Terraform plan before applying. Store state in the dedicated SWARM private
Spaces bucket under the separate state key. The provider can store sensitive
database attributes in state even when outputs are hidden. Restrict state and
backup access and keep credentials out of tfvars, terminal output and build
artifacts.

## Scope decision (issue #590)

Production stays on the retained 8 GiB SQLite volume and one replica. This
root is the supported path to a managed database, and nothing applies it
automatically.

The application already opens PostgreSQL when `SWARM_POSTGRES_URL` is set.
The chart sets that address only when the deploy variable
`SWARM_POSTGRES_ENABLED` is `true`. No further application change is required
to adopt the database this root describes.

- **Stay on SQLite** when the only need is more disk. Raise the claim size in
  the main DigitalOcean root. The volume can grow in place and still holds a
  single replica.
- **Move to managed PostgreSQL** when more than one replica, managed backups,
  or point-in-time recovery are needed. The starting size is one
  `db-s-1vcpu-1gb` node. Raise `database_size` only after watching connection
  pool pressure and storage. Matching "the same size as the existing Chomp
  database" has to be confirmed outside this repository, because that size is
  not recorded here. Do not apply this root until that size and the monthly
  cost are approved.

## Database preparation and cutover

1. Supply the VPC and workload cluster IDs. Verify region, scope, size and
   network rules in the plan. Retain the existing SWARM namespace, volume and
   load balancer.
2. Connect to the dedicated database as its managed administrator and apply
   [the database and schema grants](access.sql). Then connect as the migration
   role and apply [the runtime grants](runtime-grants.sql) before running
   migrations. The migration role owns the schema objects and the runtime role
   has table permissions.
3. Put the runtime URL in `swarm-postgres-runtime` under `url` and the
   migration URL in `swarm-postgres-migration` under `url`. Both URLs
   use the private hostname, `sslmode=verify-full` and
   `sslrootcert=/etc/swarm/postgres/ca.crt`. Mount the provider CA from
   `swarm-postgres-ca` under `ca.crt`. Use only the SWARM namespace and
   restrict access to these Kubernetes Secrets.
4. Configure the SWARM SMTP Secret and verify delivery. To enable the
   dashboard at `/admin.html`, configure an Argon2id password hash in
   `SWARM_ADMIN_PASSWORD_HASH` and an independent random 32-byte key
   encoded as hex in `SWARM_ADMIN_TOTP_HEX`. Store both in
   `swarm-platform-admin`. Enroll the operator's authenticator offline
   with SHA-256, six digits and a 30-second period.
5. Quiesce SQLite writes and take a consistent backup using the SQLite
   backup API. Retain the previous volume and protect the snapshot as
   account data. Run the SWARM image with `--migrate-postgres`, the
   migration URL, and `SWARM_SQLITE_IMPORT_SNAPSHOT` pointing to the
   mounted read-only snapshot. The import uses one transaction and
   preserves existing IDs, credential hashes and memberships.
6. When staging data parity is confirmed, set `SWARM_POSTGRES_ENABLED=true`
   and roll out an approved production revision. Argo CD runs versioned
   migrations before updating the workload. Automatic deployments do not
   apply this Terraform root.
7. Check `/ready` for datastore readiness, `/health` for process liveness
   and the reflector probe for UDP and WSS. Verify existing and new pairing,
   enrollment, credential revocation and password recovery. Route readiness,
   migration and retention failures through the SWARM monitoring system.
   Monitor connection pool pressure, storage and backup availability. Keep
   request headers, addresses and bodies out of alerts.

## Rollback and recovery

Before reopening writes, roll back using the previous chart and configuration
while retaining both stores. Once PostgreSQL receives writes, reverting to the
older SQLite snapshot loses newer changes. Roll back to a compatible application
with the same PostgreSQL schema, or restore to an isolated PostgreSQL cluster
and validate consistency before switching.

Rehearse restores against an isolated destination. Reapply permissions, use
private TLS and verify registrations, revocations and retention. Keep a restricted
record of deleted random account IDs through the backup retention window so
restored databases can reapply deletions before use. Expire SQLite snapshots and
on-demand backups under the same policy.
