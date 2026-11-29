#!/usr/bin/env bash
# Compatibility test with real NZB clients (Docker) against the local mock
# NNTP server: `scripts/client-compat.sh sab` or `scripts/client-compat.sh nzbget`.
# Publishes synthetic files with the real engine (original and random names),
# lets the client download every NZB with its default settings, restores
# names from the private manifests and verifies SHA-256 of every file.
# No real Usenet server or credentials are involved.
set -euo pipefail
CLIENT=${1:-sab}
cd "$(dirname "$0")/.."
[ -x "$HOME/.cargo/bin/cargo" ] && export PATH="$HOME/.cargo/bin:$PATH"
W=$(mktemp -d); MOCK=""; NAME="reborn-compat-$CLIENT"
PORT=${PORT:-11119}
JOBS="original-single original-set original-episodes random-single random-set random-episodes"
cleanup() {
  docker rm -f "$NAME" >/dev/null 2>&1 || true
  [ -n "$MOCK" ] && kill "$MOCK" 2>/dev/null
  if [ -n "${KEEP:-}" ]; then echo "work dir kept: $W"; else rm -rf "$W"; fi
}
trap cleanup EXIT

cargo build -q --release -p reborn-transfer --example mock_publish -p reborn-cli
mkdir -p "$W/out" "$W/config" "$W/downloads"
MOCK_BIND=0.0.0.0 ./target/release/examples/mock_publish "$PORT" "$W/out" > "$W/mock.log" 2>&1 &
MOCK=$!
for _ in $(seq 1 60); do grep -q READY "$W/mock.log" && break; sleep 1; done
RUN=(docker run -d --name "$NAME" -e PUID="$(id -u)" -e PGID="$(id -g)" -v "$W/config:/config" -v "$W/downloads:/downloads" --add-host host.docker.internal:host-gateway)

if [ "$CLIENT" = sab ]; then
  K=$(openssl rand -hex 16)
  cat > "$W/config/sabnzbd.ini" <<INI
[misc]
api_key = $K
nzb_key = $(openssl rand -hex 16)
host = 0.0.0.0
port = 8080
download_dir = /downloads/incomplete
complete_dir = /downloads/complete
host_whitelist = localhost, 127.0.0.1
# synthetic payloads are not real archives: test transport, not extraction
enable_unrar = 0
enable_7zip = 0
direct_unpack = 0
[servers]
[[mock]]
name = mock
host = host.docker.internal
port = $PORT
username = user
password = pass
connections = 4
ssl = 0
enable = 1
INI
  "${RUN[@]}" -p 127.0.0.1:18085:8080 lscr.io/linuxserver/sabnzbd:latest >/dev/null
  API="http://127.0.0.1:18085/api?apikey=$K&output=json"
  for _ in $(seq 1 60); do curl -sf "$API&mode=version" >/dev/null && break; sleep 2; done
  for n in $JOBS; do curl -sf -F "name=@$W/out/$n.nzb" "$API&mode=addfile" >/dev/null; done
  for _ in $(seq 1 150); do
    c=$(curl -sf "$API&mode=history" | python3 -c "import sys,json;print(sum(s['status'] in ('Completed','Failed') for s in json.load(sys.stdin)['history']['slots']))")
    [ "$c" = 6 ] && break; sleep 2
  done
  DONE="$W/downloads/complete"
else
  "${RUN[@]}" -e NZBGET_USER=reborn -e NZBGET_PASS=localtestpass lscr.io/linuxserver/nzbget:latest >/dev/null
  for _ in $(seq 1 60); do [ -f "$W/config/nzbget.conf" ] && break; sleep 2; done
  sleep 3; docker rm -f "$NAME" >/dev/null
  sed -i.bak -e 's/^Server1.Host=.*/Server1.Host=host.docker.internal/' -e 's/^Server1.Encryption=.*/Server1.Encryption=no/' \
    -e "s/^Server1.Port=.*/Server1.Port=$PORT/" -e 's/^Server1.Connections=.*/Server1.Connections=4/' \
    -e 's/^Unpack=.*/Unpack=no/' -e "s/^RenameAfterUnpack=.*/RenameAfterUnpack=${NZBGET_RENAME:-yes}/" -e 's/^ControlUsername=.*/ControlUsername=reborn/' -e 's/^ControlPassword=.*/ControlPassword=localtestpass/' "$W/config/nzbget.conf"
  "${RUN[@]}" -p 127.0.0.1:16789:6789 lscr.io/linuxserver/nzbget:latest >/dev/null
  U="http://reborn:localtestpass@127.0.0.1:16789/jsonrpc"
  for _ in $(seq 1 60); do curl -sf -d '{"method":"version"}' "$U" >/dev/null && break; sleep 2; done
  for n in $JOBS; do
    B=$(base64 < "$W/out/$n.nzb" | tr -d '\n')
    curl -sf -d "{\"method\":\"append\",\"params\":[\"$n.nzb\",\"$B\",\"\",0,false,false,\"\",0,\"SCORE\",[]]}" "$U" >/dev/null
  done
  for _ in $(seq 1 150); do
    c=$(curl -sf -d '{"method":"history","params":[false]}' "$U" | python3 -c "import sys,json;print(len(json.load(sys.stdin)['result']))")
    [ "$c" = 6 ] && break; sleep 2
  done
  DONE="$W/downloads/completed"
fi

echo "downloaded:"; (cd "$DONE" && find . -type f | sort)
for n in $JOBS; do
  case $n in random-*) REBORN_HOME="$W/home" ./target/release/reborn restore "$W/out/$n.manifest.json" "$DONE/$n" ;; esac
done
python3 - "$W" "$DONE" "$JOBS" <<'PY'
import sys, json, hashlib, os
w, done, jobs = sys.argv[1], sys.argv[2], sys.argv[3].split()
exp = {e["name"]: e["sha256"] for e in json.load(open(f"{w}/out/expected.json"))}
want = {"single": ["Holiday Video 2024.mkv"], "set": ["backup.part1.rar", "backup.part2.rar"], "episodes": ["Episode 1.mkv", "Episode 2.mkv"]}
fails = 0
for job in jobs:
    for f in want[job.split("-", 1)[1]]:
        p = os.path.join(done, job, f)
        ok = os.path.exists(p) and hashlib.sha256(open(p, "rb").read()).hexdigest() == exp[f]
        fails += not ok
        print("PASS" if ok else "FAIL", job, f)
print(f"{8 if False else ''}", end="")
sys.exit(1 if fails else 0)
PY
echo "$CLIENT compatibility: OK"
