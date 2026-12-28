# Hosty

[![Tests](https://github.com/Oddworks-Labs/hosty/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/Oddworks-Labs/hosty/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/Oddworks-Labs/hosty)](https://github.com/Oddworks-Labs/hosty/releases/latest)
[![License](https://img.shields.io/github/license/Oddworks-Labs/hosty)](LICENSE)

Deploy applications, databases and services to your own server. Push code, get a URL with HTTPS, and keep control of the machine.

![A Hosty project with an application, a database and a cache](docs/images/project.png)

Hosty is a single binary written in Rust, with the dashboard built in. It keeps its state in SQLite and needs only Docker, so nearly all of a small VPS is left for your applications.

## Install

On a Linux server with systemd (x86_64 or arm64), with ports 80 and 443 free:

```sh
curl -fsSL https://raw.githubusercontent.com/Oddworks-Labs/hosty/main/install.sh | sudo sh
```

The installer adds Docker if it is missing, starts Hosty as a service, and prints a link for creating your account. Later versions are installed from the dashboard, under Settings → Updates.

## What it does

**Deploy anything.** Point Hosty at a repository. It recognizes the framework, suggests settings and builds it with [Railpack](https://railpack.com) or your Dockerfile. Container images, Compose files and `hosty up` from your computer work too.

**Release safely.** New versions start next to the old one and get traffic once they are healthy. A release that fails never replaces a working one. Going back restores the exact image, settings and variables.

**Preview pull requests.** Connect GitHub in a few clicks: Hosty creates a private GitHub App for you, and you pick the repositories. GitLab connects with an access token. Every push then deploys, and every pull request gets its own address.

**Run databases and services.** PostgreSQL, MySQL, MariaDB, Redis, Valkey and MongoDB, plus templates such as n8n, Ghost and Gitea. Services in a project share a private network and can refer to each other's variables.

**Keep the data.** Scheduled backups to the server or any S3-compatible storage, and restoring with one click.

**See what happens.** Live logs, CPU, memory and network for each service and server. Get a message by email, Slack, Discord, Telegram or webhook when a deployment or backup fails or a service goes down.

**Run commands on a schedule** inside a service, and read the output of each run.

**Work together.** Teams decide who sees which project and what they may do there. Accounts can be protected with two-factor sign-in.

**Use more servers.** Add them with an SSH key. Nothing is installed on them besides Docker.

**Make it yours.** Three themes, each with its own layout and in dark and light: Modern, Focus and Ledger. Choose one under Settings, Appearance.

| Focus | Ledger |
|---|---|
| ![A service in the Focus theme](docs/images/focus.png) | ![A project in the Ledger theme](docs/images/ledger.png) |

**Automate.** Everything in the dashboard is also in the [REST API, the CLI and an MCP server](docs/api.md) for AI assistants.

## Resource use

| | |
|---|---|
| Memory when idle | 7 MB |
| Memory with 5 running services | 8 MB |
| CPU when idle | under 0.2% of one core |
| Binary, dashboard included | 8.5 MB |

Measured on x86_64 with `node tests/bench.mjs`. This is the Hosty process itself. The Caddy proxy, Docker and your applications come on top, and builds use memory while they run.

## How it compares

| | Hosty | Coolify | Dokploy | CapRover |
|---|---|---|---|---|
| Written in | Rust | PHP | TypeScript | TypeScript |
| Needs besides Docker | nothing | PostgreSQL, Redis | PostgreSQL, Redis | Docker Swarm |
| Recommended memory for the platform | under 50 MB used | 2 GB | 2 GB | 1 GB |
| Releases without downtime | yes | yes | yes | yes |
| Preview deployments | yes | yes | yes | no |
| MCP server built in | yes | no | no | no |

The other projects are older and do things Hosty does not do yet; the [roadmap](docs/roadmap.md) lists what is missing. Figures for them come from their own documentation at the time of writing. Corrections are welcome.

## Documentation

- [Running Hosty](docs/operations.md): domains, settings, updates and channels, more servers
- [API, CLI and MCP](docs/api.md)
- [Architecture](docs/architecture.md)
- [Security](SECURITY.md)
- [Roadmap and known limits](docs/roadmap.md)
- [Contributing](CONTRIBUTING.md) and the [code of conduct](CODE_OF_CONDUCT.md)
- [Changelog](CHANGELOG.md)
- [Releasing](docs/releasing.md): channels, and what is tested before a release

## License

[Apache 2.0](LICENSE)
