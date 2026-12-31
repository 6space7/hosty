# Changelog

What changed for people who run Hosty. Every release is on the [releases page](https://github.com/Oddworks-Labs/hosty/releases) with its downloads.

## 0.1.7 (2026-12-31)

- **Usage alerts:** a notification when a disk stays more than 90% full, or a service stays above 90% of its memory limit, and another when it is over. Channels that report outages get them without a change.
- **Disks no longer fill up with build cache.** From 85% on, Hosty clears cache that was not used for a day. `HOSTY_CLEAN_DISK_AT` changes the percentage or turns it off.
- A login typed into a repository address (`https://user:token@…`) is shown only to people who can change the service.

## 0.1.6 (2026-12-31)

Security fixes from a review of Hosty's own code. Please update.

- A repository or uploaded archive could make a build overwrite files that belong to Hosty, such as its database, by containing a link in the right place. Exploiting it took the ability to push to a repository that Hosty deploys, or to deploy.
- Source code that links to Hosty's own files is now refused.
- Read-only API tokens of members and administrators could read database passwords and download backups. They no longer can.
- The limit on sign-in attempts could be avoided by anything that reaches port 8787 from a private address, including deployed applications.
- Deployment logs also mask the single lines of secrets that span several lines, such as private keys, and logins inside repository addresses.
- Registry credentials stay readable for Hosty after the installer or `hosty setup-url` ran as root.

## 0.1.5 (2026-12-28)

- Checking a domain again shows that it is working and says what it found.
- A domain behind Cloudflare's proxy no longer gets a warning to create a record that may already be right. It says what to check in Cloudflare instead.

## 0.1.4 (2026-12-28)

- Hosty moved to [Oddworks-Labs/hosty](https://github.com/Oddworks-Labs/hosty). Servers on older versions find their updates through the old address.

## 0.1.3 (2026-12-28)

- **Updates from the dashboard.** Settings → Updates shows the installed version, looks for a newer one and installs it. A version that does not start is replaced by the previous one.
- **Release channels:** Stable, Beta and Edge, and optional automatic updates.
- A project's pages have their own names (Services, All deployments, All domains, …), every page shows where it is, and a project with one service opens on that service.
- Add a domain from the project's domain list, and a service from every page of a project.
- One click opens a service in the Modern theme.

## 0.1.2 (2026-12-28)

- **Adding or removing a domain, service or preview no longer interrupts other applications.** The proxy is not reloaded for them any more.
- A public domain gets its certificate at its first visit, which Hosty makes itself.
- After an upgrade, the proxy's routes are written again when Hosty starts.

## 0.1.1 (2026-12-28)

- Builds work on servers whose Docker uses the older image store.
- Faster reads from the database: simple dashboard requests use up to three times less CPU.
- The installer checks the address Hosty really listens on.

## 0.1.0 (2026-12-27)

The first release.

- Deploy from GitHub and GitLab, a Dockerfile, a Compose file, a container image or `hosty up`; frameworks are recognized and built with Railpack.
- Zero-downtime releases, health checks, rollbacks and preview deployments.
- Databases and service templates, private networking, variables and shared secrets.
- Custom domains with automatic HTTPS.
- Backups to the server or S3-compatible storage, and restoring.
- Live logs and metrics, notifications, scheduled commands.
- Teams, roles and two-factor sign-in.
- More servers over SSH.
- Connect GitHub in a few clicks through a private GitHub App.
- Three themes in dark and light.
- REST API, CLI and MCP server.
