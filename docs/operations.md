# Running Hosty

## Requirements

A Linux server with systemd, x86_64 or arm64. Hosty itself is comfortable on the smallest VPS. What you need beyond that depends on your applications: builds of JavaScript applications often want 1 to 2 GB, so add swap on small servers or deploy prebuilt images.

Ports 80 and 443 must be free and reachable. Port 8787 serves the dashboard until you give it a domain.

## After installing

1. Open the link the installer prints and create your account. Run `sudo hosty setup-url` to see it again.
2. Under Settings, set a **dashboard domain**. The dashboard is then served over HTTPS, and you can close port 8787 in the firewall. Docker traffic from the proxy reaches it internally, so also allow port 8787 from Docker's networks if your firewall filters those.
3. Set an **application domain** such as `apps.example.com` with a wildcard DNS record. Until then, applications get `*.sslip.io` addresses, which are HTTP only.
4. Turn on backups for each database and add S3 storage so they survive the server.
5. Under Settings, Notifications, choose where to hear about failed deployments, failed backups, services that go down, disks that are nearly full and services close to their memory limit.
6. Under Settings, Account, turn on two-factor sign-in.

## Connecting GitHub

Under Settings, Git accounts, choose **Connect GitHub**. GitHub asks you to name a new App, then to pick the repositories it may read. The App belongs to your account or organization, and its key is stored encrypted on your server and nowhere else.

GitHub has to reach Hosty to report pushes, so set a dashboard domain first. When you change that domain, Hosty updates the App. Removing the connection in Hosty uninstalls the App. The App's registration stays on GitHub until you delete it there.

For GitLab, or if you prefer a token to an App, connect with an access token on the same page.

## Teams

A project is visible to everyone until you choose teams for it in its settings. After that only those teams and the administrators see it, and each member has the role the team gives them there. This organizes work; see [Security](../SECURITY.md) for why it is not a barrier against members you do not trust.

## Settings

`/etc/hosty.env` holds the settings Hosty needs before it can open its database. `hosty server --help` lists them all. Restart with `sudo systemctl restart hosty`.

| Variable | Default | |
|---|---|---|
| `HOSTY_LISTEN` | `0.0.0.0:8787` | Address of the dashboard and API |
| `HOSTY_PUBLIC_HOST` | detected | IP address or hostname used in generated addresses |
| `HOSTY_HTTP_PORT`, `HOSTY_HTTPS_PORT` | `80`, `443` | Ports of the proxy |
| `HOSTY_PROXY_BIND` | `0.0.0.0` | Host address the proxy binds to |
| `HOSTY_CONCURRENCY` | `2` | Deployments and backups at the same time |
| `HOSTY_MONITOR_INTERVAL` | `30` | Seconds between health checks and measurements |
| `HOSTY_CLEAN_DISK_AT` | `85` | Percent of a disk in use from which Hosty clears build cache that was not used for a day. This is the cache of the whole Docker engine. `0` turns it off |
| `HOSTY_DATA_DIR` | `/var/lib/hosty` | Database, keys, logs, local backups |
| `HOSTY_LOG` | `info` | Log filter; read the log with `journalctl -u hosty` |

## Updates

**Settings → Updates** shows the version that is running and what its release channel offers. **Update** installs it: Hosty restarts, which takes a few seconds, and your applications keep running. If the new version does not start, the previous one is put back and the page says why.

There are three channels:

| Channel | What it gets | For |
|---|---|---|
| Stable | Tested releases | Servers you depend on. This is the default. |
| Beta | Candidates for the next release | Trying a release shortly before everyone gets it |
| Edge | A build of the newest code, every time its tests pass | Trying out what comes next |

Switching the channel never installs an older version. You get the channel's next release once it is newer than what runs.

**Automatic updates** are off unless you turn them on. With them, Hosty looks every few hours and updates when no deployment is running.

To look for updates, Hosty fetches one small file from GitHub. Nothing about your server is sent. `HOSTY_UPDATE_URL=off` in `/etc/hosty.env` stops it from looking.

Hosty has no rights to replace itself. The installer sets up a small systemd unit for that: when you press Update, Hosty leaves a request in its data directory, and the unit runs the installer of the new release as root. `journalctl -u hosty-update` shows what it did.

Running the installer again by hand updates as well, and so does `HOSTY_CHANNEL=beta` or `HOSTY_VERSION=v0.2.0` in front of it. A server that was installed before version 0.1.3 needs this once to get the Update button.

## Removing

`sh install.sh --uninstall` removes Hosty and leaves your applications and data in place.

## Moving or restoring Hosty itself

Copy `/var/lib/hosty` and `/etc/hosty.env` to the new server while Hosty is stopped, then run the installer. Volumes of applications and databases are not part of that directory: restore them from backups.

## More servers

Add one under Servers. It needs Docker with SSH access for a user who may use it. Hosty reaches the Docker socket through SSH and installs nothing. Each server runs its own proxy, so point a domain at the server its application runs on. Services on different servers do not share a private network.

## Forgotten password or lost phone

A recovery code replaces the code from your phone once. Without one, an administrator can turn off two-factor sign-in for another account under Settings, Users. On the server, `sudo hosty reset-password you@example.com` sets a new password and turns it off.
