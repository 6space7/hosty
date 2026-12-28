# Contributing

## Setup

You need Docker (with buildx and compose) and Node 24. Rust is optional: `scripts/cargo` runs cargo in a container and produces a static binary. Use plain `cargo` if you have it.

```sh
cd web && npm ci && npm run build && cd ..   # the dashboard is embedded, so build it first
scripts/cargo build
mkdir -p data && HOSTY_DATA_DIR=data HOSTY_HTTP_PORT=8080 HOSTY_HTTPS_PORT=8443 target/debug/hosty server
```

Open the link it prints. For work on the dashboard, run `npm run dev` in `web/`; it forwards API requests to port 8787.

## Checks

```sh
scripts/cargo fmt --check
scripts/cargo clippy --all-targets -- -D warnings
scripts/cargo test
node tests/e2e/run.mjs              # every suite, against real containers
node tests/e2e/run.mjs releases     # one suite
KEEP=1 node tests/e2e/run.mjs access   # leave the instance running to look around
(cd tests && npm ci) && node tests/ui.mjs   # the dashboard in a real browser, with accessibility checks
node tests/bench.mjs                # memory, CPU and binary size (use a release build)
node tests/e2e/upgrade.mjs <older hosty binary>   # an older release with data, taken over by your build
sh tests/budget.sh target/release/hosty           # limits on binary size and idle memory
```

CI runs all of these on every push and pull request, and also `tests/install.sh`, which installs, updates and removes Hosty on a fresh machine (do not run that one on a machine you need). `main` only accepts changes whose `tests` check passed; a release is built only from such a commit.

The end-to-end tests start their own Hosty under a separate Docker namespace and clean up after themselves. They do not touch other containers. The first run downloads images and takes a few minutes longer.

Add or extend a suite for every change in behavior. Failure cases matter most here: what does a user see, and does the old release keep serving?

## Adding a template

Create `templates/<id>/` with two files:

- `compose.yaml`: pin a major version of each image, use named volumes, add health checks to databases, publish no ports.
- `template.json`: name, description, category, website, the Compose service and port that receive web traffic, and the variables. `"generate": 32` creates a random secret.

`HOSTY_PUBLIC_URL` holds the public address. `scripts/cargo test` checks that every variable is declared and used.

## Adding a database engine

Add an entry to `ENGINES` in `src/engines.rs`: image, versions, credentials, connection URL, health check, and the commands to dump and restore. Then add it to the `storage` suite.

## Style

Keep dependencies few; idle memory is a feature. Error messages say what happened and what to do next, in words a person new to servers understands. Comments explain why, not what.
