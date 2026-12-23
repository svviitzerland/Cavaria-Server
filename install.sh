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

say() { printf '\033[1;33m>\033[0m %s\n' "$*"; }
ok() { printf '\033[1;32m✓\033[0m %s\n' "$*"; }
die() { printf '\033[1;31mx\033[0m %s\n' "$*" >&2; exit 1; }

usage() {
  cat <<'EOF'
Cavaria server installer

  --version <tag>   Install this release, like v0.1.0 (default: the newest stable)
  --port <n>        Port players connect to (default 7777)
  --world <name>    World name (default world)
  --seed <n|word>   Seed for a new world
  --max <n>         Most players at once (default 8)
  --motd <text>     Line shown in players' server lists
  --keepers <names> Players who may use every command, like "Ada, Bram"
  --data <dir>      Where saves live (default /var/lib/cavaria)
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

if [ "$ACTION" = "uninstall" ]; then
  if [ $ROOT -eq 1 ] && [ -f "$UNIT" ]; then
    systemctl disable --now cavaria-server >/dev/null 2>&1 || true
    rm -f "$UNIT" "$CONF"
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
install -m 0755 "$TMP/cavaria-server/cavaria-server" "$BIN/cavaria-server"
ok "Installed $BIN/cavaria-server"

if [ $SERVICE -eq 0 ]; then
  [ $ROOT -eq 1 ] || case ":$PATH:" in *":$BIN:"*) ;; *) say "Add $BIN to your PATH to run cavaria-server" ;; esac
  ok "Run it with: cavaria-server --port $PORT --world $WORLD"
  exit 0
fi

command -v systemctl >/dev/null 2>&1 || die "No systemd here. Run with --no-service and start it yourself."

# An update keeps the settings chosen at install time.
if [ "$ACTION" = "update" ] && [ -f "$CONF" ]; then
  systemctl restart cavaria-server
  ok "Updated to $VERSION and restarted"
  exit 0
fi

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

sleep 2
systemctl is-active --quiet cavaria-server || die "The service did not start. See: journalctl -u cavaria-server"
IP=$(curl -fsS --max-time 4 https://checkip.amazonaws.com 2>/dev/null | tr -d '[:space:]') || true
echo
ok "Cavaria server $VERSION is running"
echo "   Players join with:  ${IP:-<server IP>}:$PORT"
echo "   Settings:           $CONF"
echo "   Logs:               journalctl -u cavaria-server -f"
echo "   Update:             curl -fsSL https://raw.githubusercontent.com/$REPO/main/install.sh | sudo bash -s -- --update"
