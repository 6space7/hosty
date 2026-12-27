#!/bin/sh
# Installs or upgrades Hosty on a Linux server.
#
#   curl -fsSL https://raw.githubusercontent.com/6space7/hosty/main/install.sh | sudo sh
#
# Options (environment variables):
#   HOSTY_VERSION=v0.1.0   install this release instead of the newest
#   HOSTY_BINARY=./hosty   install a binary you built yourself
#   HOSTY_REPO=owner/name  download from a fork
# Remove Hosty again with:  sh install.sh --uninstall
set -eu

REPO=${HOSTY_REPO:-6space7/hosty}
BIN=/usr/local/bin/hosty
DATA=/var/lib/hosty
UNIT=/etc/systemd/system/hosty.service
ENV_FILE=/etc/hosty.env

say() { printf '%s\n' "$*"; }
fail() { printf 'Error: %s\n' "$*" >&2; exit 1; }
have() { command -v "$1" >/dev/null 2>&1; }

[ "$(uname -s)" = Linux ] || fail "Hosty runs on Linux servers."
[ "$(id -u)" = 0 ] || fail "run this as root, for example with sudo."
have systemctl || fail "systemd is required."

if [ "${1:-}" = --uninstall ]; then
  systemctl disable --now hosty 2>/dev/null || true
  rm -f "$UNIT" "$BIN" "$BIN.previous"
  systemctl daemon-reload
  say "Hosty was removed. Your applications keep running."
  say "Still there: $DATA (database, keys, backups), $ENV_FILE, and every container labelled hosty.managed."
  exit 0
fi

case "$(uname -m)" in
  x86_64 | amd64) arch=x86_64 ;;
  aarch64 | arm64) arch=aarch64 ;;
  *) fail "there is no build for $(uname -m)." ;;
esac

# --- dependencies ---

packages() {
  if have apt-get; then
    apt-get update -qq && DEBIAN_FRONTEND=noninteractive apt-get install -y -qq "$@" >/dev/null
  elif have dnf; then dnf install -y -q "$@"
  elif have yum; then yum install -y -q "$@"
  elif have zypper; then zypper -q install -y "$@"
  else fail "please install these yourself first: $*"
  fi
}
missing=
for tool in curl tar git; do have $tool || missing="$missing $tool"; done
if ! have ssh; then
  if have apt-get; then missing="$missing openssh-client"; else missing="$missing openssh-clients"; fi
fi
if [ -n "$missing" ]; then
  say "Installing$missing"
  # shellcheck disable=SC2086
  packages $missing ca-certificates
fi

if ! have docker; then
  say "Installing Docker"
  curl -fsSL https://get.docker.com | sh >/dev/null 2>&1 || fail "Docker could not be installed. See https://docs.docker.com/engine/install/"
fi
systemctl enable --now docker >/dev/null 2>&1 || true
docker info >/dev/null 2>&1 || fail "Docker is installed but not running."
docker buildx version >/dev/null 2>&1 || fail "Docker is missing the buildx plugin (package docker-buildx-plugin)."
docker compose version >/dev/null 2>&1 || fail "Docker is missing the compose plugin (package docker-compose-plugin)."

# --- binary ---

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
if [ -n "${HOSTY_BINARY:-}" ]; then
  cp "$HOSTY_BINARY" "$work/hosty"
else
  if [ -n "${HOSTY_VERSION:-}" ]; then url="https://github.com/$REPO/releases/download/$HOSTY_VERSION"
  else url="https://github.com/$REPO/releases/latest/download"; fi
  say "Downloading Hosty"
  file="hosty-linux-$arch.tar.gz"
  curl -fsSL --proto '=https' -o "$work/$file" "$url/$file" || fail "no release found at $url"
  curl -fsSL --proto '=https' -o "$work/SHA256SUMS" "$url/SHA256SUMS" || fail "the release has no checksums."
  (cd "$work" && grep " $file\$" SHA256SUMS | sha256sum -c - >/dev/null) || fail "the checksum does not match."
  tar -xzf "$work/$file" -C "$work" hosty
fi
chmod 755 "$work/hosty"
version=$("$work/hosty" --version) || fail "the binary does not run on this machine."

# --- service ---

if ! id hosty >/dev/null 2>&1; then
  useradd --system --home-dir "$DATA" --shell "$(command -v nologin || echo /bin/false)" hosty
fi
usermod -aG docker hosty
install -d -m 700 -o hosty -g hosty "$DATA"
if [ ! -e "$ENV_FILE" ]; then
  printf '# Settings read when Hosty starts. All of them: hosty server --help\n#HOSTY_PUBLIC_HOST=203.0.113.10\n#HOSTY_LISTEN=0.0.0.0:8787\n' > "$ENV_FILE"
fi
cat > "$UNIT" <<UNIT_END
[Unit]
Description=Hosty deployment platform
After=network-online.target docker.service
Wants=network-online.target
Requires=docker.service

[Service]
User=hosty
SupplementaryGroups=docker
Environment=HOME=$DATA
EnvironmentFile=-$ENV_FILE
ExecStart=$BIN server
Restart=always
RestartSec=2
TimeoutStopSec=30
NoNewPrivileges=yes
ProtectSystem=strict
ReadWritePaths=$DATA
PrivateTmp=yes
ProtectHome=yes
ProtectKernelTunables=yes
ProtectKernelModules=yes
ProtectKernelLogs=yes
ProtectControlGroups=yes
ProtectClock=yes
ProtectHostname=yes
PrivateDevices=yes
RestrictSUIDSGID=yes
RestrictNamespaces=yes
RestrictRealtime=yes
LockPersonality=yes
SystemCallArchitectures=native
CapabilityBoundingSet=
UMask=0077
LimitNOFILE=65536

[Install]
WantedBy=multi-user.target
UNIT_END

upgrade=
if [ -e "$BIN" ]; then upgrade=1; cp "$BIN" "$BIN.previous"; fi
install -m 755 "$work/hosty" "$BIN.new" && mv "$BIN.new" "$BIN"
systemctl daemon-reload
systemctl enable hosty >/dev/null 2>&1
systemctl restart hosty

listen=$(sed -n 's/^HOSTY_LISTEN=//p' "$ENV_FILE" | tail -n 1)
port=${listen##*:}
case "${listen%:*}" in
  "" | 0.0.0.0 | "[::]") host=127.0.0.1 ;;
  *) host=${listen%:*} ;;
esac
healthy() { curl -fsS -o /dev/null --max-time 2 "http://$host:${port:-8787}/api/v1/health" 2>/dev/null; }
tries=0
until healthy; do
  tries=$((tries + 1))
  if [ $tries -ge 60 ]; then
    if [ -n "$upgrade" ]; then
      mv "$BIN.previous" "$BIN" && systemctl restart hosty
      fail "the new version did not start, so the previous one was put back. Details: journalctl -u hosty"
    fi
    fail "Hosty did not start. Details: journalctl -u hosty"
  fi
  sleep 1
done

say ""
# shellcheck source=/dev/null
if link=$(set -a; . "$ENV_FILE"; set +a; "$BIN" setup-url 2>/dev/null); then
  say "$version is running. Create your account:"
  say ""
  say "  $link"
  say ""
  say "If the page does not open, allow ports 80, 443 and ${port:-8787} in your firewall."
else
  say "$version is running."
fi
