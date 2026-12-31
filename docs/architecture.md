# Architecture

Hosty is one Rust binary. It serves the dashboard, the REST API and the MCP endpoint, runs a persistent job queue, and drives Docker. There is no other process to operate apart from the Caddy container it manages.

```
browser, CLI, MCP client ──▶ hosty (Axum, SQLite, job queue, monitor)
                                │ Docker Engine API
            ┌───────────────────┴────────────────────┐
            ▼ unix socket                            ▼ unix socket over SSH
      this server                              other servers
      Caddy ─▶ containers                      Caddy ─▶ containers
```

## Layout

| Path | What it does |
|---|---|
| `src/main.rs`, `config.rs`, `app.rs` | Start-up, `HOSTY_*` settings, shared state |
| `src/api/` | REST API. The table in `mod.rs` declares every route once, with the role it needs; the router, permission checks and OpenAPI document come from it |
| `src/deploy/` | The pipeline: detection, builds, Compose, variables, logs, release |
| `src/docker.rs` | A small Docker Engine client |
| `src/proxy.rs` | Renders Caddy's configuration from the database |
| `src/update.rs`, `install.sh` | Release channels; the installer also carries out updates asked for in the dashboard |
| `src/servers.rs` | SSH tunnels, provisioning, host statistics |
| `src/jobs.rs` | The job queue |
| `src/monitor.rs` | Health reconciliation, metrics, schedules, cleanup |
| `src/usage.rs` | Clears old build cache before a disk fills; alerts about disks and memory limits |
| `src/engines.rs`, `backup.rs`, `s3.rs` | Databases, backups, S3 |
| `src/git.rs`, `github_app.rs` | GitHub and GitLab: repositories, webhooks, the GitHub App and its short-lived tokens |
| `src/notify.rs`, `tasks.rs`, `totp.rs` | Notifications, scheduled commands, two-factor codes |
| `src/mcp.rs`, `cli.rs` | The MCP server and the command line client, both on top of the REST API |
| `web/` | The React dashboard, embedded into the binary at build time |
| `web/src/lib/look.ts`, `web/src/index.css` | Themes: the choice is kept per browser, colours are variables per theme and mode, and the few layout differences ask `useLook()` |
| `templates/` | One-click services |
| `migrations/` | The database schema |

## State

Everything lives in the data directory, `/var/lib/hosty` by default:

- `hosty.db`: SQLite in WAL mode. A snapshot is taken daily and seven are kept.
- `master.key`: encrypts variables, tokens, credentials and release snapshots (XChaCha20-Poly1305). **Back this file up.** Without it the secrets in the database cannot be read.
- `logs/`, `backups/`, `builds/`: deployment logs, local backups, and checkouts. A checkout is removed after its deployment unless a Compose stack mounts files from it.

Containers, networks and volumes carry `hosty.*` labels, so Hosty always finds what belongs to it.

## A deployment

1. A row in `deployments` and a row in `jobs` are written. Jobs for one service run one at a time.
2. The source is fetched and turned into an image tagged with the deployment's id. A Dockerfile is used when there is one, Railpack otherwise. Both build with BuildKit. Image deployments skip this.
3. Variables are resolved: project variables, then the service's own, then references such as `${{postgres.DATABASE_URL}}`.
4. The release command runs, if there is one.
5. New containers start next to the old ones and are probed from inside the proxy container, over the path real traffic takes.
6. Caddy moves traffic. The old containers finish their open requests and are removed.

If any step fails, the new containers are removed and the old release keeps serving. The configuration and variables of a release are stored encrypted with it, so a rollback restores the exact image, settings and variables.

Services with a volume or a public port cannot run twice at once. They are stopped before the new container starts, so they have a short interruption.

**Routing without reloads.** A Caddy reload closes connections it has accepted but not yet read from, so a busy server loses a few requests each time. Hosty therefore gives Caddy one configuration that names no host. Every address is a directory of empty files whose names carry the answer: the containers behind it, whether it uses HTTPS, where it redirects. Caddy looks the host up on each request, and a deployment, a new domain, a preview or a change of replicas only renames files. Certificates for public domains are issued at the first request, after Caddy has asked whether Hosty knows the host. Only certificates from the built-in authority (`tls: internal`) and the certificate e-mail are part of the configuration and need a reload.

## Permissions

The `guard` in `src/api/mod.rs` compares each request with the access column of the route table. For a route that names a project or something inside one, `teams::scope` first replaces the account's role with its role in that project, or answers 404 if the project is hidden from it. A test checks that no route with an id escapes this. Lists filter with `teams::hidden`.

## Failure recovery

- **Hosty stops.** Containers and Caddy keep running. Interrupted jobs are queued again on start and a half-finished release is cleaned up first.
- **A container dies.** Docker restarts it. The monitor starts containers that are missing or stopped and restores the proxy.
- **The server reboots.** Docker restarts the containers, Caddy resumes its last configuration, systemd starts Hosty.
- **A remote server disappears.** It is marked offline, its tunnel reconnects with increasing delays, and jobs for other servers are unaffected.

## Why it is small

SQLite replaces a database server and a queue. The Docker client covers only the calls Hosty makes. Metrics are averaged after a day and dropped after a week. The runtime uses two worker threads, and password hashing, the only memory-hungry operation, runs once at a time. Builds and database dumps are separate processes, streamed and never held in memory. `node tests/bench.mjs` measures the result.

## Growing further

These are the places where larger features attach:

- **Remote builds**: `deploy/build.rs` receives a Docker target and only that decides where a build runs. A build server needs a target that differs from the runtime server and a registry to pass the image through.
- **Hosted control plane**: remote servers need no agent, so the control plane does not have to run where applications do. More than one control plane instance would need a different database; all SQL is behind `db.rs` helpers, and jobs are claimed in a transaction.
- **Several servers for one service**: a service has one `server_id` today. Replicas elsewhere need a network between servers and a proxy that reaches them.
