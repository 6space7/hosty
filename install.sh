#!/bin/sh
# Installs or upgrades Hosty on a Linux server.
#
#   curl -fsSL https://raw.githubusercontent.com/Oddworks-Labs/hosty/main/install.sh | sudo sh
#
# Options (environment variables):
#   HOSTY_CHANNEL=beta     follow another release channel: stable (default), beta or edge
#   HOSTY_VERSION=v0.1.0   install this release instead of the newest of the channel
#   HOSTY_BINARY=./hosty   install a binary you built yourself
#   HOSTY_REPO=owner/name  download from a fork
# Remove Hosty again with:  sh install.sh --uninstall
#
# Later updates start in the dashboard (Settings, Updates). Hosty has no rights to replace itself:
# it leaves a request in its data directory, and a systemd unit runs this script with --update.
set -eu

REPO=${HOSTY_REPO:-Oddworks-Labs/hosty}
# Where the channels and the releases are published. Hosty reads the first one too.
CHANNELS=${HOSTY_UPDATE_URL:-https://raw.githubusercontent.com/$REPO/channels}
RELEASES=${HOSTY_RELEASES_URL:-https://github.com/$REPO/releases/download}
BIN=/usr/local/bin/hosty
LIB=/usr/local/lib/hosty
DATA=/var/lib/hosty
UNIT=/etc/systemd/system/hosty.service
UPDATE_UNIT=/etc/systemd/system/hosty-update.service
UPDATE_WATCH=/etc/systemd/system/hosty-update.path
ENV_FILE=/etc/hosty.env

say() { printf '%s\n' "$*"; }
fail() { printf 'Error: %s\n' "$*" >&2; exit 1; }
have() { command -v "$1" >/dev/null 2>&1; }

[ "$(uname -s)" = Linux ] || fail "Hosty runs on Linux servers."
[ "$(id -u)" = 0 ] || fail "run this as root, for example with sudo."
have systemctl || fail "systemd is required."

# Downloads over HTTPS only, except from this machine, where the tests publish their releases.
fetch() {
  case "$1" in
    http://127.0.0.1:* | http://localhost:*) curl -fsSL --proto '=http' -o "$2" "$1" ;;
    *) curl -fsSL --proto '=https' -o "$2" "$1" ;;
  esac
}
# A release is named v1.2.3, v1.2.3-beta.1 or edge. The name becomes part of a path.
release_name() {
  case "$1" in
    edge) return 0 ;;
    v[0-9]*) case "$1" in *[!A-Za-z0-9.-]*) return 1 ;; *) return 0 ;; esac ;;
    *) return 1 ;;
  esac
}
# Prints the release a channel offers.
offered() {
  fetch "$CHANNELS/$1" "$2/channel" || return 1
  sed -n 's/^tag=//p' "$2/channel" | head -n 1
}

if [ "${1:-}" = --uninstall ]; then
  systemctl disable --now hosty-update.path 2>/dev/null || true
  systemctl disable --now hosty 2>/dev/null || true
  rm -f "$UNIT" "$UPDATE_UNIT" "$UPDATE_WATCH" "$BIN" "$BIN.previous"
  rm -rf "$LIB"
  systemctl daemon-reload
  say "Hosty was removed. Your applications keep running."
  say "Still there: $DATA (database, keys, backups), $ENV_FILE, and every container labelled hosty.managed."
  exit 0
fi

# --- an update asked for in the dashboard ---

if [ "${1:-}" = --update ]; then
  state=/run/hosty-update
  mkdir -p "$state"
  report() {
    printf 'state=%s\nmessage=%s\n' "$1" "$2" > "$state/status.new"
    chmod 644 "$state/status.new"
    mv "$state/status.new" "$state/status"
    say "$2"
  }
  # Hosty wrote this file, and Hosty runs applications that people upload. Trust nothing in it
  # beyond the name of a channel.
  channel=$(head -c 16 "$DATA/update-request" 2>/dev/null | head -n 1 || true)
  rm -f "$DATA/update-request"
  case "$channel" in
    stable | beta | edge) ;;
    *) exit 0 ;;
  esac
  work=$(mktemp -d)
  trap 'rm -rf "$work"' EXIT
  report running "Looking up the $channel channel"
  tag=$(offered "$channel" "$work") || { report failed "The $channel channel could not be read."; exit 1; }
  release_name "$tag" || { report failed "The $channel channel names no release."; exit 1; }
  fetch "$RELEASES/$tag/install.sh" "$work/install.sh" || { report failed "The installer of $tag could not be downloaded."; exit 1; }
  report running "Installing $tag"
  # The release brings its own installer, so that a release can change how it is installed.
  if HOSTY_VERSION=$tag sh "$work/install.sh" > "$work/log" 2>&1; then
    report "done" "Updated to $("$BIN" --version)"
  else
    cat "$work/log"
    report failed "$(grep '^Error: ' "$work/log" | tail -n 1 | cut -c 8-)"
    exit 1
  fi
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
channel=${HOSTY_CHANNEL:-stable}
case "$channel" in
  stable | beta | edge) ;;
  *) fail "there is no channel called $channel. Choose stable, beta or edge." ;;
esac
if [ -n "${HOSTY_BINARY:-}" ]; then
  cp "$HOSTY_BINARY" "$work/hosty"
  # Updates need this script on the disk. Piped into a shell, it has no file to copy.
  case "$0" in */*) [ -f "$0" ] && cp "$0" "$work/install.sh" ;; esac
else
  tag=${HOSTY_VERSION:-}
  if [ -z "$tag" ]; then tag=$(offered "$channel" "$work") || tag=; fi
  if [ -n "$tag" ]; then
    release_name "$tag" || fail "$tag is not the name of a release."
    url="$RELEASES/$tag"
  elif [ "$channel" = stable ]; then url="https://github.com/$REPO/releases/latest/download"
  else fail "the $channel channel has no release yet."
  fi
  say "Downloading Hosty"
  file="hosty-linux-$arch.tar.gz"
  fetch "$url/$file" "$work/$file" || fail "no release found at $url"
  fetch "$url/SHA256SUMS" "$work/SHA256SUMS" || fail "the release has no checksums."
  (cd "$work" && grep " $file\$" SHA256SUMS | sha256sum -c - >/dev/null) || fail "the checksum does not match."
  tar -xzf "$work/$file" -C "$work" hosty
  fetch "$url/install.sh" "$work/install.sh" || true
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
# The channel chosen here is where the dashboard starts. It can be changed there.
if [ -n "${HOSTY_CHANNEL:-}" ] && ! grep -q '^HOSTY_CHANNEL=' "$ENV_FILE"; then
  printf 'HOSTY_CHANNEL=%s\n' "$channel" >> "$ENV_FILE"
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

# Updates from the dashboard: a request in the data directory starts this script as root.
if [ -f "$work/install.sh" ] && grep -q -e '--update' "$work/install.sh"; then
  install -d -m 755 "$LIB"
  install -m 755 "$work/install.sh" "$LIB/install.sh"
  cat > "$UPDATE_UNIT" <<UNIT_END
[Unit]
Description=Update Hosty
After=network-online.target

[Service]
Type=oneshot
EnvironmentFile=-$ENV_FILE
ExecStart=/bin/sh $LIB/install.sh --update
UNIT_END
  cat > "$UPDATE_WATCH" <<UNIT_END
[Unit]
Description=Watch for an update of Hosty asked for in the dashboard

[Path]
PathExists=$DATA/update-request

[Install]
WantedBy=multi-user.target
UNIT_END
else
  systemctl disable --now hosty-update.path 2>/dev/null || true
  rm -f "$UPDATE_UNIT" "$UPDATE_WATCH"
fi

upgrade=
if [ -e "$BIN" ]; then upgrade=1; cp "$BIN" "$BIN.previous"; fi
install -m 755 "$work/hosty" "$BIN.new" && mv "$BIN.new" "$BIN"
systemctl daemon-reload
systemctl enable hosty >/dev/null 2>&1
if [ -e "$UPDATE_WATCH" ]; then systemctl enable --now hosty-update.path >/dev/null 2>&1; fi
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
