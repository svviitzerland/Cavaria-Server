#!/usr/bin/env bash
# Installs, updates or removes the Cavaria dedicated server on Linux.
#
#   curl -fsSL https://raw.githubusercontent.com/svviitzerland/Cavaria-Server/main/install.sh | sudo bash
#
# Options go after `bash -s --`, for example:
#
#   curl -fsSL .../install.sh | sudo bash -s -- --port 7777 --world friends --max 6
#
# Run as root it sets up a system service that starts on boot. Run as a normal user it only
# installs the program into ~/.local/bin.
set -euo pipefail

REPO="svviitzerland/Cavaria-Server"
VERSION=""
PORT=7777
WORLD="world"
MAX=8
MOTD=""
KEEPERS=""
SEED=""
DATA="/var/lib/cavaria"
ACTION="install"
SERVICE=1
AUTO=""

say() { printf '\033[1;33m>\033[0m %s\n' "$*"; }
ok() { printf '\033[1;32m✓\033[0m %s\n' "$*"; }
die() { printf '\033[1;31mx\033[0m %s\n' "$*" >&2; exit 1; }

usage() {
  cat <<'EOF'
Cavaria server installer

  --version <tag>   Install this release, like v0.2.2 (default: the newest stable)
  --port <n>        Port players connect to (default 7777)
  --world <name>    World name (default world)
  --seed <n|word>   Seed for a new world
  --max <n>         Most players at once (default 8)
  --motd <text>     Line shown in players' server lists
  --keepers <names> Players who may use every command, like "Ada, Bram"
  --data <dir>      Where saves live (default /var/lib/cavaria)
  --no-auto-update  Do not look for new releases by itself. Without this a new server does,
                    once an hour, and moves on only while nobody plays
  --auto-update     Turn that on for a server that is installed already (with --update)
  --no-service      Only install the program, no system service
  --update          Install the newest release and restart, keeping settings
  --uninstall       Stop and remove the service and program (saves are kept)
  --help            This text
EOF
}

while [ $# -gt 0 ]; do
  case "$1" in
    --version) VERSION="${2:?}"; shift 2 ;;
    --port) PORT="${2:?}"; shift 2 ;;
    --world) WORLD="${2:?}"; shift 2 ;;
    --seed) SEED="${2:?}"; shift 2 ;;
    --max) MAX="${2:?}"; shift 2 ;;
    --motd) MOTD="${2:?}"; shift 2 ;;
    --keepers) KEEPERS="${2:?}"; shift 2 ;;
    --data) DATA="${2:?}"; shift 2 ;;
    --no-service) SERVICE=0; shift ;;
    --auto-update) AUTO=1; shift ;;
    --no-auto-update) AUTO=0; shift ;;
    --update) ACTION="update"; shift ;;
    --uninstall) ACTION="uninstall"; shift ;;
    -h|--help) usage; exit 0 ;;
    *) die "Unknown option $1 (see --help)" ;;
  esac
done

MOTD=$(printf '%s' "$MOTD" | tr -d '\042\044\134\140' | cut -c1-80)
KEEPERS=$(printf '%s' "$KEEPERS" | tr -d '\042\044\134\140' | cut -c1-200)
[ -z "$SEED" ] || [[ "$SEED" =~ ^[A-Za-z0-9_-]+$ ]] || die "--seed may only use letters, digits, - and _"
if ! [[ "$PORT" =~ ^[0-9]+$ ]] || [ "$PORT" -lt 1 ] || [ "$PORT" -gt 65535 ]; then
  die "--port needs a number from 1 to 65535"
fi
[[ "$MAX" =~ ^[0-9]+$ ]] || die "--max needs a number"
[[ "$WORLD" =~ ^[A-Za-z0-9_-]+$ ]] || die "--world may only use letters, digits, - and _"
[ "$(uname -s)" = "Linux" ] || die "This installer is for Linux. On Windows, download the zip from https://github.com/$REPO/releases"

ROOT=0
[ "$(id -u)" -eq 0 ] && ROOT=1
if [ $ROOT -eq 1 ]; then BIN=/usr/local/bin; else BIN="$HOME/.local/bin"; SERVICE=0; fi
UNIT=/etc/systemd/system/cavaria-server.service
CONF=/etc/cavaria-server.conf
UPDATER=/usr/local/bin/cavaria-server-update
TIMER=/etc/systemd/system/cavaria-server-update

if [ "$ACTION" = "uninstall" ]; then
  if [ $ROOT -eq 1 ] && [ -f "$UNIT" ]; then
    systemctl disable --now cavaria-server >/dev/null 2>&1 || true
    systemctl disable --now cavaria-server-update.timer >/dev/null 2>&1 || true
    rm -f "$UNIT" "$CONF" "$UPDATER" "$TIMER.service" "$TIMER.timer"
    systemctl daemon-reload
  fi
  rm -f "$BIN/cavaria-server"
  ok "Removed. Saves are still in $DATA"
  exit 0
fi

need() { command -v "$1" >/dev/null 2>&1 || die "Please install $1 first"; }
need curl
need tar
SHA=""
command -v sha256sum >/dev/null 2>&1 && SHA="sha256sum"

case "$(uname -m)" in
  x86_64|amd64) ASSET="cavaria-server-linux-x86_64.tar.gz" ;;
  aarch64|arm64) ASSET="cavaria-server-linux-arm64.tar.gz" ;;
  *) die "No build for $(uname -m) yet" ;;
esac

if [ -z "$VERSION" ]; then
  say "Looking up the newest release"
  # The newest stable release. Alpha and beta builds only when asked for with --version,
  # or when there is no stable one yet.
  JSON=$(curl -fsSL "https://api.github.com/repos/$REPO/releases/latest" 2>/dev/null) \
    || JSON=$(curl -fsSL "https://api.github.com/repos/$REPO/releases?per_page=1") || JSON=""
  VERSION=$(printf '%s' "$JSON" | grep '"tag_name"' | head -n1 | sed -E 's/.*"tag_name": *"([^"]+)".*/\1/') || true
  [ -n "$VERSION" ] || die "Could not reach GitHub to find the newest release"
fi
[[ "$VERSION" =~ ^v[0-9]+\.[0-9]+\.[0-9]+(-[a-z]+\.[0-9]+)?$ ]] || die "Odd version: $VERSION"

TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT
URL="https://github.com/$REPO/releases/download/$VERSION"
say "Downloading Cavaria server $VERSION ($ASSET)"
curl -fsSL -o "$TMP/$ASSET" "$URL/$ASSET" || die "Download failed: $URL/$ASSET"
if [ -n "$SHA" ] && curl -fsSL -o "$TMP/SHA256SUMS" "$URL/SHA256SUMS" 2>/dev/null; then
  (cd "$TMP" && grep " $ASSET\$" SHA256SUMS | $SHA -c --quiet -) || die "Checksum does not match. Not installing."
  ok "Checksum matches"
fi
tar -C "$TMP" -xzf "$TMP/$ASSET"
mkdir -p "$BIN"

# Looks for a new release once an hour. It leaves a server alone while somebody plays.
auto_update() {
  if [ "$1" = 0 ]; then
    systemctl disable --now cavaria-server-update.timer >/dev/null 2>&1 || true
    rm -f "$UPDATER" "$TIMER.service" "$TIMER.timer"
    systemctl daemon-reload
    ok "It does not update by itself"
    return
  fi
  cat > "$UPDATER" <<EOF
#!/usr/bin/env bash
# Moves the Cavaria server to the newest stable release while nobody plays. Made by install.sh.
set -euo pipefail
setting() { sed -n "s/^\$1=//p" $CONF | tail -n1 | sed 's/^"//;s/"\$//'; }
PORT=\$(setting PORT)
failed="\$(setting DATA)/backups/failed"
have="v\$($BIN/cavaria-server --version)"
newest=\$(curl -fsSL "https://api.github.com/repos/$REPO/releases/latest" | grep '"tag_name"' | head -n1 | cut -d'"' -f4)
[[ "\$newest" =~ ^v[0-9]+\.[0-9]+\.[0-9]+\$ ]] || { echo "GitHub did not say what is newest"; exit 0; }
[ "\$have" != "\$newest" ] || exit 0
[ "\$(printf '%s\n%s\n' "\$have" "\$newest" | sort -V | tail -n1)" = "\$newest" ] || exit 0
# One that did not start here is not tried again. The next one is.
if [ -f "\$failed" ] && [ "\$(cat "\$failed")" = "\$newest" ]; then echo "\$newest did not start here before. Waiting for the next"; exit 0; fi
players=\$($BIN/cavaria-server --status "127.0.0.1:\$PORT" | sed -n 's/^players: //p') || players=0
if [ "\${players:-0}" -gt 0 ]; then echo "\$newest is out. Waiting until nobody plays (\$players now)"; exit 0; fi
curl -fsSL "https://raw.githubusercontent.com/$REPO/main/install.sh" | bash -s -- --update --version "\$newest"
EOF
  chmod 0755 "$UPDATER"
  cat > "$TIMER.service" <<EOF
[Unit]
Description=Move the Cavaria server to the newest release
After=network-online.target

[Service]
Type=oneshot
ExecStart=$UPDATER
EOF
  cat > "$TIMER.timer" <<EOF
[Unit]
Description=Look for a new Cavaria server once an hour

[Timer]
OnBootSec=10min
OnUnitActiveSec=1h
RandomizedDelaySec=10min

[Install]
WantedBy=timers.target
EOF
  systemctl daemon-reload
  systemctl enable --now cavaria-server-update.timer >/dev/null 2>&1
  ok "It updates by itself while nobody plays"
}
# A value of the settings file. It is read and never run: people write in it by hand.
setting() { sed -n "s/^$1=//p" "$CONF" | tail -n1 | sed 's/^"//;s/"$//'; }
answers() { # whether the server answers within 30 seconds
  # Before v0.2.2 a server could not be asked.
  if ! "$BIN/cavaria-server" --version >/dev/null 2>&1; then
    sleep 3
    systemctl is-active --quiet cavaria-server
    return
  fi
  for _ in $(seq 30); do
    "$BIN/cavaria-server" --status "127.0.0.1:$1" >/dev/null 2>&1 && return 0
    sleep 1
  done
  return 1
}

# An update keeps the settings, puts a copy of the world aside, and goes back if the new server
# does not come up.
if [ "$ACTION" = "update" ] && [ $SERVICE -eq 1 ] && [ -f "$CONF" ]; then
  PORT=$(setting PORT)
  WORLD=$(setting WORLD)
  DATA=$(setting DATA)
  KEEP="$DATA/backups"
  COPY="$KEEP/$WORLD-before-$VERSION.cav"
  install -d -m 0750 -o cavaria -g cavaria "$KEEP"
  systemctl stop cavaria-server
  if [ -f "$DATA/$WORLD.cav" ]; then
    cp -p "$DATA/$WORLD.cav" "$COPY"
    # The five newest copies stay.
    find "$KEEP" -maxdepth 1 -name "$WORLD-before-*.cav" -printf '%T@ %p\n' | sort -rn | tail -n +6 | cut -d' ' -f2- \
      | while read -r f; do rm -f "$f"; done
  fi
  [ ! -f "$BIN/cavaria-server" ] || cp -p "$BIN/cavaria-server" "$TMP/before"
  install -m 0755 "$TMP/cavaria-server/cavaria-server" "$BIN/cavaria-server"
  systemctl start cavaria-server || true
  if ! answers "$PORT"; then
    systemctl stop cavaria-server || true
    [ ! -f "$TMP/before" ] || install -m 0755 "$TMP/before" "$BIN/cavaria-server"
    [ ! -f "$COPY" ] || cp -p "$COPY" "$DATA/$WORLD.cav"
    echo "$VERSION" > "$KEEP/failed"
    systemctl reset-failed cavaria-server || true
    systemctl start cavaria-server
    die "$VERSION did not start, so the version before runs again. See: journalctl -u cavaria-server"
  fi
  rm -f "$KEEP/failed"
  ok "Updated to $VERSION. The world as it was is in $KEEP"
  [ -z "$AUTO" ] || auto_update "$AUTO"
  exit 0
fi
install -m 0755 "$TMP/cavaria-server/cavaria-server" "$BIN/cavaria-server"
ok "Installed $BIN/cavaria-server"

if [ $SERVICE -eq 0 ]; then
  [ $ROOT -eq 1 ] || case ":$PATH:" in *":$BIN:"*) ;; *) say "Add $BIN to your PATH to run cavaria-server" ;; esac
  ok "Run it with: cavaria-server --port $PORT --world $WORLD"
  exit 0
fi

command -v systemctl >/dev/null 2>&1 || die "No systemd here. Run with --no-service and start it yourself."

id cavaria >/dev/null 2>&1 || useradd --system --home "$DATA" --shell /usr/sbin/nologin cavaria 2>/dev/null \
  || useradd --system --home "$DATA" --shell /sbin/nologin cavaria
mkdir -p "$DATA"
chown cavaria:cavaria "$DATA"
chmod 0750 "$DATA"

# Keepers stand in a file beside the save, one name a line. The server adds to it.
if [ -n "$KEEPERS" ]; then
  printf '%s\n' "$KEEPERS" | tr ',' '\n' | sed 's/^ *//;s/ *$//' | grep . >> "$DATA/$WORLD.keepers"
  chown cavaria:cavaria "$DATA/$WORLD.keepers"
fi

# Settings live in one file, so they can be changed later without running this again.
{
  echo "# Cavaria server settings. Edit, then: sudo systemctl restart cavaria-server"
  echo "PORT=$PORT"
  echo "WORLD=$WORLD"
  echo "MAX=$MAX"
  echo "MOTD=\"$MOTD\""
  echo "DATA=$DATA"
} > "$CONF"
chmod 0644 "$CONF"

# The seed only matters the first time, when the world is made.
SEEDARG=""
[ -n "$SEED" ] && SEEDARG=" --seed $SEED"
cat > "$UNIT" <<EOF
[Unit]
Description=Cavaria dedicated server
After=network-online.target
Wants=network-online.target

[Service]
User=cavaria
EnvironmentFile=$CONF
WorkingDirectory=$DATA
ExecStart=$BIN/cavaria-server --port \${PORT} --world \${WORLD} --max \${MAX} --data \${DATA} --motd \${MOTD}$SEEDARG
Restart=always
RestartSec=5
NoNewPrivileges=true
ProtectSystem=strict
ProtectHome=true
ReadWritePaths=$DATA
PrivateTmp=true

[Install]
WantedBy=multi-user.target
EOF

systemctl daemon-reload
systemctl enable --now cavaria-server >/dev/null 2>&1
systemctl restart cavaria-server

# Open the port if a local firewall is on. Cloud firewalls (security groups) still need it too.
if command -v ufw >/dev/null 2>&1 && ufw status 2>/dev/null | grep -q "Status: active"; then
  ufw allow "$PORT/tcp" >/dev/null && ok "Opened $PORT/tcp in ufw"
elif command -v firewall-cmd >/dev/null 2>&1 && firewall-cmd --state >/dev/null 2>&1; then
  firewall-cmd --quiet --permanent --add-port="$PORT/tcp" && firewall-cmd --quiet --reload && ok "Opened $PORT/tcp in firewalld"
fi

answers "$PORT" || die "The service did not start. See: journalctl -u cavaria-server"
auto_update "${AUTO:-1}"
IP=$(curl -fsS --max-time 4 https://checkip.amazonaws.com 2>/dev/null | tr -d '[:space:]') || true
echo
ok "Cavaria server $VERSION is running"
echo "   Players join with:  ${IP:-<server IP>}:$PORT"
echo "   Settings:           $CONF"
echo "   Logs:               journalctl -u cavaria-server -f"
echo "   Update:             curl -fsSL https://raw.githubusercontent.com/$REPO/main/install.sh | sudo bash -s -- --update"
