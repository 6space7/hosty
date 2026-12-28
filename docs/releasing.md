# Releasing

## Channels

A release goes to one of three channels. A server follows one of them (Settings → Updates).

| Channel | Published when | Named |
|---|---|---|
| Stable | A tag `v1.2.3` is pushed | `v1.2.3` |
| Beta | A tag `v1.2.3-beta.1` is pushed | `v1.2.3-beta.1` |
| Edge | A commit lands on `main` and its tests pass | `edge`, replaced each time |

Which release a channel offers is written in a small file per channel on the `channels` branch:

```text
version=0.2.0
tag=v0.2.0
build=214
notes=https://github.com/Oddworks-Labs/hosty/releases/tag/v0.2.0
```

`build` is the number of commits the release was built from. It puts all builds in one order, across channels, and Hosty only ever offers a build with a higher number than its own. That is why switching channels cannot install something older. A channel also offers what a calmer channel has when that is newer: a stable release reaches beta and edge servers too.

## What happens before a release

Every push and pull request runs `.github/workflows/ci.yml`:

- `check`: formatting, lints, unit tests, the shell scripts
- `e2e`: real deployments against Docker, in groups, plus one group on ARM
- `ui`: the dashboard in a browser, in all three themes, with accessibility checks
- `install`: the installer on a fresh machine, an update through a channel started from the API, an update that fails and is taken back, and removal

`.github/workflows/release.yml` publishes. It never publishes a commit whose tests have not passed: an edge build starts when the tests of a commit on `main` succeed, and a tag waits for the tests of its commit and stops if they fail. Each release carries checksums and a build provenance attestation.

`.github/workflows/audit.yml` looks for dependencies with known security problems every week, and Dependabot proposes updates.

## Making a release

1. Set `version` in `Cargo.toml` (and run a build so that `Cargo.lock` follows): `0.2.0`, or `0.2.0-beta.1` for a beta.
2. Commit, push to `main`.
3. Tag that commit and push the tag: `git tag v0.2.0 && git push origin v0.2.0`.

The workflow refuses a tag that does not match the version in `Cargo.toml`, and a tag on a commit that was never tested. Tag the newest commit of a push, since only that one gets a test run.

A beta that holds up becomes the stable release by tagging the same code again as `v0.2.0`, after changing the version.

## If a release is bad

Servers put the previous version back by themselves when a new one does not start. For a release that starts but misbehaves, publish a fixed one with a higher version; there is no way to make servers go back. Until then, point the channel at the last good release again by restoring its file on the `channels` branch, so that servers that have not updated yet are not offered the bad one.
