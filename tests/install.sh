#!/bin/sh
# Installs Hosty on this machine from a release channel, updates it from the dashboard's API,
# lets an update fail and removes everything again. It changes the machine it runs on, so it is
# for one nobody needs: CI runs it on a fresh runner.
#
#   sudo sh tests/install.sh <binary of an older build> <binary of a newer build>
#
# Both binaries need a build number (HOSTY_BUILD), the second one a higher one.
set -eu

old=$(realpath "$1")
new=$(realpath "$2")
root=$(cd "$(dirname "$0")/.." && pwd)
site=$(mktemp -d)
port=18999
api=http://127.0.0.1:18787
case "$(uname -m)" in x86_64 | amd64) arch=x86_64 ;; *) arch=aarch64 ;; esac

step() { printf '\n== %s\n' "$*"; }
fail() {
  printf 'FAILED: %s\n' "$*" >&2
  journalctl -u hosty -u hosty-update --no-pager -n 40 2>/dev/null || true
  exit 1
}
# Tries for up to $1 seconds.
until_ok() {
  limit=$1
  shift
  n=0
  until "$@" >/dev/null 2>&1; do
    n=$((n + 1))
    [ $n -lt "$limit" ] || return 1
    sleep 1
  done
}
# Publishes a binary as a release and points the stable channel at it.
publish() {
  tag=$1 binary=$2 build=$3
  dir=$site/releases/$tag
  mkdir -p "$dir/pack" "$site/channels"
  cp "$binary" "$dir/pack/hosty"
  tar -czf "$dir/hosty-linux-$arch.tar.gz" -C "$dir/pack" hosty
  rm -r "$dir/pack"
  (cd "$dir" && sha256sum "hosty-linux-$arch.tar.gz" > SHA256SUMS)
  cp "$root/install.sh" "$dir/install.sh"
  printf 'version=%s\ntag=%s\nbuild=%s\nnotes=https://example.com/%s\n' "${tag#v}" "$tag" "$build" "$tag" > "$site/channels/stable"
}
version() { /usr/local/bin/hosty --version; }
healthy() { curl -fsS -o /dev/null --max-time 2 "$api/api/v1/health"; }
status() { sed -n 's/^state=//p' /run/hosty-update/status 2>/dev/null; }
# For until_ok, which has to look again on every try.
is_version() { [ "$(version)" = "$1" ]; }
is_status() { [ "$(status)" = "$1" ]; }
gone() { [ ! -e "$1" ]; }
call() { curl -fsS -b "$site/cookies" -H "origin: $api" -H 'content-type: application/json' "$@"; }
field() { sed -n "s/.*\"$1\":\\([^,}]*\\).*/\\1/p" | tr -d '"'; }

python3 -m http.server "$port" --bind 127.0.0.1 --directory "$site" >/dev/null 2>&1 &
server=$!
trap 'kill $server 2>/dev/null || true; rm -rf "$site"' EXIT

# Ports and names of their own, so that a machine that already serves something is left alone.
cat > /etc/hosty.env <<ENV
HOSTY_UPDATE_URL=http://127.0.0.1:$port/channels
HOSTY_RELEASES_URL=http://127.0.0.1:$port/releases
HOSTY_LISTEN=127.0.0.1:18787
HOSTY_NAMESPACE=hosty-installed
HOSTY_PROXY_BIND=127.0.0.1
HOSTY_HTTP_PORT=18980
HOSTY_HTTPS_PORT=18943
ENV
export HOSTY_UPDATE_URL="http://127.0.0.1:$port/channels" HOSTY_RELEASES_URL="http://127.0.0.1:$port/releases"

step "install from the stable channel"
old_version=$("$old" --version)
new_version=$("$new" --version)
[ "$old_version" != "$new_version" ] || fail "the two binaries are the same version"
publish v0.0.1 "$old" 1
until_ok 10 curl -fsS -o /dev/null "http://127.0.0.1:$port/channels/stable" || fail "the test's release server did not start"
sh "$root/install.sh"
[ "$(version)" = "$old_version" ] || fail "installed $(version), expected $old_version"
healthy || fail "not healthy after the installation"
systemctl is-active --quiet hosty-update.path || fail "updates are not being watched for"

step "the dashboard finds the next release"
publish v0.0.2 "$new" 2
# shellcheck source=/dev/null
link=$(set -a; . /etc/hosty.env; set +a; /usr/local/bin/hosty setup-url)
call -c "$site/cookies" -o /dev/null -d "{\"token\":\"${link##*token=}\",\"email\":\"admin@example.com\",\"name\":\"Admin\",\"password\":\"correct horse battery\"}" "$api/api/v1/setup"
found=$(call -X POST "$api/api/v1/system/update/check")
[ "$(printf %s "$found" | field available)" = true ] || fail "no update offered: $found"
[ "$(printf %s "$found" | field can_apply)" = true ] || fail "the server cannot update itself: $found"

step "update from the dashboard"
call -X POST -o /dev/null "$api/api/v1/system/update/apply"
until_ok 90 is_version "$new_version" || fail "still $(version)"
until_ok 30 is_status "done" || fail "the update reports $(cat /run/hosty-update/status)"
until_ok 30 healthy || fail "not healthy after the update"
after=$(call "$api/api/v1/system/update")
[ "$(printf %s "$after" | field available)" = false ] || fail "the update is still offered: $after"

step "a request for anything but a channel is ignored"
su -s /bin/sh hosty -c "printf 'stable; touch /tmp/hosty-test-owned\n' > /var/lib/hosty/update-request"
until_ok 20 gone /var/lib/hosty/update-request || fail "the request was not picked up"
sleep 2
[ ! -e /tmp/hosty-test-owned ] || fail "the request was run as a command"
[ "$(version)" = "$new_version" ] || fail "the version changed"

step "a channel that names something odd is refused"
printf 'version=9\ntag=v9/../../x\nbuild=9\n' > "$site/channels/stable"
su -s /bin/sh hosty -c "echo stable > /var/lib/hosty/update-request"
until_ok 30 is_status failed || fail "the update reports $(cat /run/hosty-update/status)"

step "a release that does not start is taken back"
# shellcheck disable=SC2016
printf '#!/bin/sh\n[ "$1" = --version ] && echo "hosty 9.9.9" && exit 0\nsleep 3600\n' > "$site/broken"
chmod 755 "$site/broken"
publish v0.0.3 "$site/broken" 3
su -s /bin/sh hosty -c "echo stable > /var/lib/hosty/update-request"
until_ok 30 is_status running || fail "the update did not start: $(cat /run/hosty-update/status)"
until_ok 150 is_status failed || fail "the update reports $(cat /run/hosty-update/status)"
grep -q 'previous one was put back' /run/hosty-update/status || fail "unexpected reason: $(cat /run/hosty-update/status)"
[ "$(version)" = "$new_version" ] || fail "left on $(version)"
until_ok 30 healthy || fail "not healthy after the failed update"

step "uninstall"
sh "$root/install.sh" --uninstall
[ ! -e /usr/local/bin/hosty ] && [ ! -e /etc/systemd/system/hosty-update.path ] && [ ! -e /usr/local/lib/hosty ] || fail "files were left behind"
! systemctl is-active --quiet hosty || fail "Hosty is still running"
docker ps -aq --filter label=hosty.managed=hosty-installed | xargs -r docker rm -f >/dev/null
rm -rf /var/lib/hosty /etc/hosty.env

printf '\nThe installer and updates work.\n'
