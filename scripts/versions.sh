#!/usr/bin/env bash
# Lets a server program play with those of earlier releases, both ways round: stand-in players of
# each join a server of the other. A change that shuts out players who have not updated shows here
# and not in their game.
#
#   scripts/versions.sh path/to/cavaria-server [how many earlier releases, default 3]
#
# Releases before v0.2.2 need the very same version and are left out. A new server that says it no
# longer speaks the protocol of an old one (OLDEST in the game's src/net/mod.rs) does so on
# purpose, and that is told and not an error.
set -euo pipefail
NEW=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
MANY=${2:-3}
REPO=svviitzerland/Cavaria-Server
FIRST=v0.2.2
SECS=15
case "$(uname -m)" in x86_64) ARCH=x86_64 ;; *) ARCH=arm64 ;; esac
TMP=$(mktemp -d)
PID=""
trap '[ -z "$PID" ] || kill "$PID" 2>/dev/null || true; rm -rf "$TMP"' EXIT

mine="v$("$NEW" --version)"
tags=$(curl -fsSL "https://api.github.com/repos/$REPO/releases?per_page=30" \
  | grep -o '"tag_name": *"[^"]*"' | cut -d'"' -f4 | grep -E '^v[0-9]+\.[0-9]+\.[0-9]+$' | sort -rV) || tags=""
port=47800
bad=0

serve() { # program, port: starts it and waits until it answers
  "$1" --bind 127.0.0.1 --port "$2" --seed 5 --data "$TMP/w$2" > "$TMP/log$2" 2>&1 &
  PID=$!
  for _ in $(seq 40); do
    "$NEW" --status "127.0.0.1:$2" > "$TMP/said" 2>/dev/null && return 0
    sleep 0.25
  done
  cat "$TMP/log$2"; return 1
}
said() { sed -n "s/^$1: //p" "$TMP/said"; }
meet() { # server program, players' program, what to call it
  port=$((port + 1))
  serve "$1" "$port"
  if "$2" --visit "127.0.0.1:$port" --bots 2 --for "$SECS"; then echo "ok    $3"; else echo "FAIL  $3"; cat "$TMP/log$port"; bad=1; fi
  kill "$PID"; wait "$PID" 2>/dev/null || true
  PID=""
}

port=$((port + 1)); serve "$NEW" "$port"; oldest=$(said oldest); kill "$PID"; wait "$PID" 2>/dev/null || true; PID=""
n=0
for t in $tags; do
  [ "$t" != "$mine" ] || continue
  [ "$(printf '%s\n%s\n' "$FIRST" "$t" | sort -V | head -n1)" = "$FIRST" ] || continue
  [ "$n" -lt "$MANY" ] || break
  n=$((n + 1))
  mkdir -p "$TMP/$t"
  curl -fsSL "https://github.com/$REPO/releases/download/$t/cavaria-server-linux-$ARCH.tar.gz" | tar -xz -C "$TMP/$t"
  old="$TMP/$t/cavaria-server/cavaria-server"
  port=$((port + 1)); serve "$old" "$port"; speaks=$(said protocol); kill "$PID"; wait "$PID" 2>/dev/null || true; PID=""
  if [ "$speaks" -lt "$oldest" ]; then
    echo "apart $t speaks protocol $speaks, $mine nothing before $oldest"
    continue
  fi
  meet "$old" "$NEW" "players of $mine on a server of $t"
  meet "$NEW" "$old" "players of $t on a server of $mine"
done
[ "$n" -gt 0 ] || echo "No earlier release from $FIRST on to play with yet."
exit $bad
