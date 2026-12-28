#!/bin/sh
# Fails when a release build grows past what Hosty promises: a small download and little memory
# when nothing happens. The limits leave room above today's numbers; raise them on purpose only.
#
#   sh tests/budget.sh target/release/hosty
set -eu

binary=$(realpath "$1")
max_size_mb=11   # the binary, with the dashboard inside
max_idle_mb=16   # resident memory of the idle control plane; the README promises under 50
port=18797
data=$(mktemp -d)

size_kb=$(($(wc -c < "$binary") / 1024))
HOSTY_DATA_DIR=$data HOSTY_LISTEN=127.0.0.1:$port HOSTY_NAMESPACE=hosty-budget HOSTY_PROXY_BIND=127.0.0.1 \
  HOSTY_HTTP_PORT=18981 HOSTY_HTTPS_PORT=18944 HOSTY_UPDATE_URL=off "$binary" server > "$data/log" 2>&1 &
pid=$!
finish() {
  kill "$pid" 2>/dev/null || true
  wait "$pid" 2>/dev/null || true
  docker ps -aq --filter label=hosty.managed=hosty-budget | xargs -r docker rm -fv > /dev/null 2>&1 || true
  docker network ls -q --filter label=hosty.managed=hosty-budget | xargs -r docker network rm > /dev/null 2>&1 || true
  rm -rf "$data"
}
trap finish EXIT

n=0
until curl -fs -o /dev/null --max-time 2 "http://127.0.0.1:$port/api/v1/health"; do
  n=$((n + 1))
  if [ $n -ge 30 ]; then
    cat "$data/log"
    echo "FAILED: Hosty did not start" >&2
    exit 1
  fi
  sleep 1
done
# Load the dashboard once, then let the proxy come up and everything settle.
curl -fsS --compressed -o /dev/null "http://127.0.0.1:$port/"
sleep 45
idle_kb=$(sed -n 's/^VmRSS:[[:space:]]*\([0-9]*\).*/\1/p' "/proc/$pid/status")

printf 'binary  %s.%s MB (limit %s)\n' $((size_kb / 1024)) $((size_kb % 1024 * 10 / 1024)) "$max_size_mb"
printf 'idle    %s.%s MB (limit %s)\n' $((idle_kb / 1024)) $((idle_kb % 1024 * 10 / 1024)) "$max_idle_mb"
if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
  printf 'Binary %s.%s MB, idle memory %s.%s MB\n' $((size_kb / 1024)) $((size_kb % 1024 * 10 / 1024)) $((idle_kb / 1024)) $((idle_kb % 1024 * 10 / 1024)) >> "$GITHUB_STEP_SUMMARY"
fi
[ "$size_kb" -le $((max_size_mb * 1024)) ] || { echo "FAILED: the binary is larger than $max_size_mb MB" >&2; exit 1; }
[ "$idle_kb" -le $((max_idle_mb * 1024)) ] || { echo "FAILED: idle memory is above $max_idle_mb MB" >&2; exit 1; }
