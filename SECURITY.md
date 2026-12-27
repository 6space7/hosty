# Security

Please report vulnerabilities through "Report a vulnerability" on the repository's Security tab, not in a public issue.

## What to expect from Hosty

- **Passwords** are hashed with Argon2id. Sign-in attempts are limited per address, and codes per account. Two-factor sign-in works with any authenticator app; its key is encrypted and a code works once. Session and API tokens are stored only as hashes.
- **Secrets** (variables, Git tokens and GitHub App keys, notification addresses, registry and S3 credentials, release snapshots) are encrypted with XChaCha20-Poly1305. The key is `master.key` in the data directory, readable only by the `hosty` user. Someone who copies both the database and the key can read everything.
- **Deployment logs** mask the values of variables. An application can still print its own secrets to its runtime log.
- **The dashboard** refuses cross-site requests, cannot be shown inside another site, and loads nothing from other sites. Over HTTPS it tells browsers never to go back to HTTP.
- **GitHub** is connected through an App limited to the repositories you choose. It can read code, set commit statuses and comment on pull requests, but not change code. Hosty uses tokens that expire after an hour.
- **Webhooks** need a valid signature. Pull requests from forks are never deployed.
- **Databases** are reachable only inside their project's network unless you open a public port.

## What to keep in mind

- **Members can control the server.** Deploying means running containers, and a Compose file may mount any directory. Give the member and administrator roles only to people you would give root to. Viewers cannot change anything or see secret values. Teams hide projects in the dashboard, API and CLI, but a member who can deploy anywhere could still reach other projects through Docker.
- The `hosty` user is in the `docker` group, which is equivalent to root. The same is true for the SSH user on additional servers.
- Projects are separated by network, not by strong isolation. Do not run code you do not trust next to code you do.
- Until you set a dashboard domain, the dashboard uses plain HTTP on port 8787. Do that first.
