#!/usr/bin/env bash
# Prove against a real phpIPAM that the CLI never changes data.
#
#   dev/phpipam/setup.sh && dev/phpipam/readonly-check.sh [path/to/phpipam]
#
# 1. Fingerprints every table in phpIPAM's database.
# 2. Runs every CLI command against https://localhost:8443, and drives the TUI in tmux.
# 3. Fingerprints again and fails on any difference. Only phpIPAM's own sign-in bookkeeping may
#    change: the token expiry and last-login time on the user, the API app's last-access time,
#    web sessions, and "User login" / token-expiry rows in phpIPAM's audit log.
# 4. Reads the TLS proxy's access log and fails on any request other than a GET to an endpoint
#    on the list below, or the sign-in POST / token DELETE on /api/<app>/user/.
set -euo pipefail
# Resolve the binary path before changing directory, so a relative argument works.
HERE=$(cd "$(dirname "$0")" && pwd)
BIN=$(realpath "${1:-$HERE/../../target/debug/phpipam}")
cd "$HERE"
CA="$PWD/tls/ca.crt"
# The read-WRITE app on purpose: phpIPAM would accept any write from it, so only the CLI's own
# guard stands between these commands and the data.
APP=tuirw

sql() { docker compose exec -T db mariadb -uroot -prootpw -N -B phpipam "$@"; }

# Columns phpIPAM itself updates on every sign-in or API call.
VOLATILE_USERS="'editDate','lastLogin','lastActivity','token','token_valid_until'"
VOLATILE_API="'app_last_access'"
SKIP_TABLES="'users','api','logs','php_sessions'"

fingerprint() {
  local tables
  tables=$(sql -e "SELECT GROUP_CONCAT(CONCAT('\`', table_name, '\`') ORDER BY table_name)
                   FROM information_schema.tables
                   WHERE table_schema='phpipam' AND table_name NOT IN ($SKIP_TABLES)")
  sql -e "CHECKSUM TABLE $tables EXTENDED"
  for t in users api; do
    local skip=$VOLATILE_USERS; [ "$t" = api ] && skip=$VOLATILE_API
    local cols
    cols=$(sql -e "SELECT GROUP_CONCAT(CONCAT('COALESCE(\`', column_name, '\`, \"<null>\")') ORDER BY ordinal_position)
                   FROM information_schema.columns
                   WHERE table_schema='phpipam' AND table_name='$t' AND column_name NOT IN ($skip)")
    sql -e "SELECT '$t', COUNT(*), MD5(GROUP_CONCAT(CONCAT_WS('|', $cols) ORDER BY id SEPARATOR '\n')) FROM \`$t\`"
  done
}

before=$(fingerprint)
log_id=$(sql -e "SELECT COALESCE(MAX(id), 0) FROM logs")
log_lines=$(docker compose logs --no-log-prefix tls 2>/dev/null | wc -l)

home=$(mktemp -d)
trap 'rm -rf "$home"' EXIT
run() {
  echo "+ phpipam $*"
  HOME="$home" XDG_CONFIG_HOME="$home/cfg" XDG_DATA_HOME="$home/data" XDG_CACHE_HOME="$home/cache" \
    PHPIPAM_PASSWORD='Secret123!' "$BIN" "$@" >/dev/null
}
run login lab --url https://localhost:8443 --app-id "$APP" --user Admin --ca-file "$CA"
run servers list
run ip find 10.10.1.10            # no cache yet: looks up subnet, section and location live
run ip find 2001:db8:10::10 --json
run ip find 10.99.99.99
run cache sync
run servers list --json
run locations list
run subnets list
run subnets list --section Datacenter --location "Amsterdam DC" --json
run ip find 10.10.1.10 --json
# The TUI, driven in a real terminal: sync, browse, find, sign out locally and sign in again.
tui_screen() { tmux capture-pane -p -t ro-tui; }
tui_keys() { for k in "$@"; do tmux send-keys -t ro-tui "$k"; sleep 0.4; done; }
tui_wait() { # wait for text on screen
  for _ in $(seq 1 40); do tui_screen | grep -qF "$1" && return 0; sleep 0.25; done
  echo "FAIL: the TUI never showed \"$1\":"; tui_screen; exit 1
}
echo "+ phpipam tui (in tmux)"
tmux kill-session -t ro-tui 2>/dev/null || true
tmux new-session -d -s ro-tui -x 150 -y 45 \
  "env HOME='$home' XDG_CONFIG_HOME='$home/cfg' XDG_DATA_HOME='$home/data' XDG_CACHE_HOME='$home/cache' '$BIN' tui -s lab"
tui_wait "Hot subnets"
tui_keys r; tui_wait "Synced"
tui_keys Tab Enter j j G g Escape          # open the hot subnet, scroll, back to the dashboard
tui_keys / d b 0 1 Enter Enter; tui_wait "db01.dc"
tui_keys Escape Escape                      # back to the dashboard, then the server list
tui_keys l; tui_wait "Signed out"
tui_keys Enter; tui_wait "Sign in to lab"
tmux send-keys -t ro-tui -l 'Secret123!'; tui_keys Enter; tui_wait "Hot subnets"
tui_keys q
sleep 0.5
tmux kill-session -t ro-tui 2>/dev/null || true
run logout
run login lab
run logout --revoke

after=$(fingerprint)
fail=0

if [ "$before" != "$after" ]; then
  echo "FAIL: phpIPAM data changed:"
  diff <(echo "$before") <(echo "$after") || true
  fail=1
fi

# phpIPAM's audit log may only gain sign-in rows (a login, a token-expiry bump, or the token
# being set or cleared by sign-in and `logout --revoke`).
unexpected_logs=$(sql -e "SELECT id, command, details FROM logs WHERE id > $log_id
  AND NOT (command = 'User login'
           OR (command REGEXP '^users object [0-9]+ edit\$'
               AND details REGEXP '^Object [0-9]+ in users edited\\\\. id: [0-9]+ (token: [A-Za-z0-9_-]+ )?token_valid_until: ([0-9 .:-]+|NULL)\$'))")
if [ -n "$unexpected_logs" ]; then
  echo "FAIL: unexpected phpIPAM log entries:"
  echo "$unexpected_logs"
  fail=1
fi

# Every request the proxy saw.
requests=$(docker compose logs --no-log-prefix tls 2>/dev/null | tail -n +"$((log_lines + 1))" \
  | sed -nE 's/.*"([A-Z]+) ([^ ]+) HTTP[^"]*".*/\1 \2/p')
allowed="^(GET /api/$APP/(sections|subnets|folders|vlan|tools/locations)/([0-9]+/)?|GET /api/$APP/addresses/(tags/)?|GET /api/$APP/subnets/[0-9]+/addresses/|GET /api/$APP/addresses/search/[0-9a-fA-F:.]+/|(POST|DELETE) /api/$APP/user/)\$"
bad=$(echo "$requests" | grep -Ev "$allowed" || true)
if [ -n "$bad" ]; then
  echo "FAIL: requests outside the read-only allowlist:"
  echo "$bad"
  fail=1
fi
gets=$(echo "$requests" | grep -c '^GET ' || true)
posts=$(echo "$requests" | grep -c "^POST /api/$APP/user/\$" || true)
deletes=$(echo "$requests" | grep -c "^DELETE /api/$APP/user/\$" || true)
if [ "$gets" -lt 10 ] || [ "$posts" -ne 3 ] || [ "$deletes" -ne 1 ]; then
  echo "FAIL: expected 10+ GETs, 3 sign-ins (CLI twice, TUI once) and 1 revoke; saw $gets GETs, $posts POSTs, $deletes DELETEs"
  echo "$requests"
  fail=1
fi

if [ "$fail" = 0 ]; then
  echo "OK: $gets reads, $posts sign-ins, $deletes revoke; no phpIPAM data changed."
fi
exit "$fail"
