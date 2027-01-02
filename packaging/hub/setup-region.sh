#!/usr/bin/env bash
#   sudo bash setup-region.sh --hub https://hub.playlibre.net --name eu --token <token> [--repo llamasjc/playlibre] [--domain relay-eu.playlibre.net]
set -euo pipefail

[ "$(id -u)" = 0 ] || { echo "Run it with sudo: sudo bash $0 $*"; exit 1; }

conf=/etc/playlibre/region.conf
HUB=https://hub.playlibre.net
NAME=""
TOKEN=""
REPO=llamasjc/playlibre
PING_PORT=7431
PING_URL=""
MAX_GAME_SERVERS=8
PLAYERS_PER_SERVER=12
FIRST_UDP_PORT=7500
DOMAIN=""
RELAY_PORT=7432
[ -f "$conf" ] && . "$conf"
while [ $# -gt 0 ]; do
    case "$1" in
        --hub) HUB="$2"; shift 2 ;;
        --name) NAME="$2"; shift 2 ;;
        --token) TOKEN="$2"; shift 2 ;;
        --repo) REPO="$2"; shift 2 ;;
        --ping-url) PING_URL="$2"; shift 2 ;;
        --ping-port) PING_PORT="$2"; shift 2 ;;
        --max-game-servers) MAX_GAME_SERVERS="$2"; shift 2 ;;
        --players-per-server) PLAYERS_PER_SERVER="$2"; shift 2 ;;
        --domain) DOMAIN="$2"; PING_URL=""; shift 2 ;;
        *) echo "unknown option $1"; exit 1 ;;
    esac
done
[ -n "$NAME" ] && [ -n "$TOKEN" ] || { echo "Say --name <region> and --token <token>."; exit 1; }
if ! command -v jq >/dev/null || ! command -v ufw >/dev/null; then
    apt-get update -q
    DEBIAN_FRONTEND=noninteractive apt-get install -y -q curl jq ufw
fi
if [ -n "$DOMAIN" ] && ! command -v caddy >/dev/null; then
    apt-get update -q
    DEBIAN_FRONTEND=noninteractive apt-get install -y -q caddy
fi
[ -z "$DOMAIN" ] || [ -n "$PING_URL" ] || PING_URL="https://$DOMAIN/ping"
[ -n "$PING_URL" ] || PING_URL="http://$(ip -4 route get 1.1.1.1 | awk '{for (i = 1; i < NF; i++) if ($i == "src") print $(i + 1)}'):$PING_PORT/ping"

install -d -m 755 /etc/playlibre
umask 077
cat > "$conf" <<CONF
HUB="$HUB"
NAME="$NAME"
TOKEN="$TOKEN"
REPO="$REPO"
PING_PORT="$PING_PORT"
PING_URL="$PING_URL"
MAX_GAME_SERVERS="$MAX_GAME_SERVERS"
PLAYERS_PER_SERVER="$PLAYERS_PER_SERVER"
FIRST_UDP_PORT="$FIRST_UDP_PORT"
DOMAIN="$DOMAIN"
RELAY_PORT="$RELAY_PORT"
CONF
printf 'PLAYLIBRE_REGION_TOKEN=%s\n' "$TOKEN" > /etc/playlibre/region.env
umask 022

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
release="$(curl -fsSL "https://api.github.com/repos/$REPO/releases?per_page=30" \
    | jq -c '[.[] | select(.draft | not) | select(any(.assets[]; .name == "playlibre-server-linux-x86_64"))]
        | sort_by(.published_at) | last // empty')"
[ -n "$release" ] || { echo "No release of $REPO has playlibre-server-linux-x86_64."; exit 1; }
asset() { jq -r --arg n "$1" '.assets[] | select(.name == $n) | .browser_download_url' <<<"$release"; }
for name in playlibre-hub-linux-x86_64 playlibre-server-linux-x86_64 SHA256SUMS.txt; do
    curl -fsSL "$(asset "$name")" -o "$work/$name"
done
(cd "$work" && grep -E ' (playlibre-hub|playlibre-server)-linux-x86_64$' SHA256SUMS.txt | sha256sum --check --strict --quiet) \
    || { echo "Checksums don't match."; exit 1; }
install -m 755 "$work/playlibre-hub-linux-x86_64" /usr/local/bin/playlibre-hub
install -m 755 "$work/playlibre-server-linux-x86_64" /usr/local/bin/playlibre
echo "Installed $(jq -r .tag_name <<<"$release")."

relay_flags=""
[ -z "$DOMAIN" ] || relay_flags="--relay $RELAY_PORT --relay-url https://$DOMAIN"

id playlibre >/dev/null 2>&1 || useradd --system --home-dir /var/lib/playlibre --shell /usr/sbin/nologin playlibre
install -d -o playlibre -g playlibre -m 750 /var/lib/playlibre /var/lib/playlibre/game-servers

cat > /etc/systemd/system/playlibre-region.service <<UNIT
[Unit]
Description=PlayLibre region $NAME
After=network-online.target
Wants=network-online.target
StartLimitIntervalSec=0

[Service]
User=playlibre
Group=playlibre
EnvironmentFile=/etc/playlibre/region.env
ExecStart=/usr/local/bin/playlibre-hub region $HUB --name $NAME --ping-url $PING_URL --port $PING_PORT --game-servers /usr/local/bin/playlibre --game-server-dir /var/lib/playlibre/game-servers --max-game-servers $MAX_GAME_SERVERS --players-per-server $PLAYERS_PER_SERVER --first-udp-port $FIRST_UDP_PORT $relay_flags
Environment=HOME=/var/lib/playlibre
Restart=always
RestartSec=2
NoNewPrivileges=yes
ProtectSystem=strict
ProtectHome=yes
PrivateTmp=yes
ReadWritePaths=/var/lib/playlibre

[Install]
WantedBy=multi-user.target
UNIT
systemctl daemon-reload
systemctl enable playlibre-region >/dev/null
systemctl restart playlibre-region

if [ -n "$DOMAIN" ]; then
    install -d /etc/caddy/sites
    grep -q 'import /etc/caddy/sites/\*' /etc/caddy/Caddyfile 2>/dev/null \
        || echo 'import /etc/caddy/sites/*.caddy' > /etc/caddy/Caddyfile
    cat > /etc/caddy/sites/region.caddy <<CADDY
$DOMAIN {
    @relay path /relay
    reverse_proxy @relay 127.0.0.1:$RELAY_PORT
    reverse_proxy 127.0.0.1:$PING_PORT
}
CADDY
    systemctl enable caddy >/dev/null 2>&1 || true
    systemctl reload caddy 2>/dev/null || systemctl restart caddy
fi

ufw allow OpenSSH >/dev/null
if [ -n "$DOMAIN" ]; then
    ufw allow 80/tcp >/dev/null
    ufw allow 443/tcp >/dev/null
    ufw delete allow "$PING_PORT/tcp" >/dev/null 2>&1 || true
else
    ufw allow "$PING_PORT/tcp" >/dev/null
fi
ufw allow "$FIRST_UDP_PORT:$((FIRST_UDP_PORT + 2 * MAX_GAME_SERVERS - 1))/udp" >/dev/null
ufw --force enable >/dev/null
echo "Region $NAME runs for $HUB. Ping: $PING_URL${DOMAIN:+ Relay: https://$DOMAIN}"
