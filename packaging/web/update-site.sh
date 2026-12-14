#!/usr/bin/env bash
# Puts the website online from the same version the Hub on this server runs
# (its release tag, or its commit when built from source), or from the latest
# GitHub release when there is no Hub here. When that changes, it sets the
# site up again with the fetched copy's own setup-site.sh. A timer runs it
# every 10 minutes; run it by hand with: sudo playlibre-site-update --now
set -euo pipefail

[ "$(id -u)" = 0 ] || { echo "Run it with sudo."; exit 1; }
conf=/etc/playlibre/site.conf
[ -f "$conf" ] || { echo "No $conf: run setup-site.sh first."; exit 1; }
REPO=""
. "$conf"
[ -n "$REPO" ] || { echo "No REPO in $conf, so there is nothing to update from."; exit 0; }

log() { echo "playlibre-site-update: $*"; }
checkout=/var/lib/playlibre-site/repo
if [ ! -d "$checkout/.git" ]; then
    rm -rf "$checkout"
    install -d -m 755 /var/lib/playlibre-site
    git clone -q --depth 1 --filter=blob:none --sparse "https://github.com/$REPO.git" "$checkout"
    git -C "$checkout" sparse-checkout set web packaging/web
fi
git -C "$checkout" remote set-url origin "https://github.com/$REPO.git"
done_file=/var/lib/playlibre-site/online
before="$(cat "$done_file" 2>/dev/null || true)"
hub=/var/lib/playlibre-update
hub_on="$(cat "$hub/release" 2>/dev/null || true)"
case "$hub_on" in
    main-*)
        now="$(cat "$hub/commit" 2>/dev/null || true)"
        if [ -z "$now" ]; then
            source_dir="$(SOURCE_DIR=""; . /etc/playlibre/hub.conf 2>/dev/null; echo "$SOURCE_DIR")"
            now="$(git -c safe.directory='*' -C "$source_dir" rev-parse "${hub_on#main-}" 2>/dev/null || true)"
        fi
        [ -n "$now" ] || { log "the Hub is on $hub_on but its commit isn't known yet; leaving the site as it is"; exit 0; }
        ref="$now"
        ;;
    ?*)
        now="$hub_on"
        ref="refs/tags/$hub_on"
        ;;
    *)
        now="$(curl -fsSL --retry 3 -H "Accept: application/vnd.github+json" \
            "https://api.github.com/repos/$REPO/releases/latest" \
            | grep -o '"tag_name": *"[^"]*"' | head -n 1 | sed 's/.*"\([^"]*\)"$/\1/')" || true
        [ -n "$now" ] || { log "no release of $REPO yet; leaving the site as it is"; exit 0; }
        ref="refs/tags/$now"
        ;;
esac
# The browser player (Play in browser) is built by the release, not kept
# in the repository: fetch the one from this release, or from the release of
# the Hub's commit when it runs main, and check it against the release's checksums.
player_tag="$now"
case "$hub_on" in
    main-*)
        player_tag="$(git ls-remote --tags "https://github.com/$REPO.git" 'v*' 2>/dev/null \
            | awk -v c="$now" '$1 == c { t = $2; sub(/^refs\/tags\//, "", t); sub(/\^\{\}$/, "", t); print t; exit }')" || true
        ;;
esac
player_url="https://github.com/$REPO/releases/download/$player_tag/playlibre-web-player.tar.gz"
if [ "$before" = "$now waiting" ] && [ "${1:-}" != --now ]; then
    [ -n "$player_tag" ] && curl -fsIL --retry 3 -o /dev/null "$player_url" || exit 0
    log "the browser player for $now is ready"
fi
# Nothing new, unless the site has no browser player yet and its release
# now has one (a site put online by an older updater never fetched it).
if [ "$now" = "$before" ] && [ "${1:-}" != --now ]; then
    [ -f /var/www/playlibre/player/playlibre_web_bg.wasm ] && exit 0
    [ -n "$player_tag" ] || exit 0
    curl -fsIL --retry 3 -o /dev/null "$player_url" || exit 0
    log "the site has no browser player yet; fetching it"
fi
git -C "$checkout" fetch -q --depth 1 origin "$ref" || { log "could not fetch $now from github.com/$REPO"; exit 1; }
git -C "$checkout" reset -q --hard FETCH_HEAD
[ -f "$checkout/web/index.html" ] || { log "$now has no web/index.html; leaving the site as it is"; exit 1; }
rm -rf "$checkout/web/player"
ready=no
if [ -n "$player_tag" ]; then
    got="$(mktemp -d)"
    base="https://github.com/$REPO/releases/download/$player_tag"
    if curl -fsSL --retry 3 -o "$got/playlibre-web-player.tar.gz" "$base/playlibre-web-player.tar.gz" \
        && curl -fsSL --retry 3 -o "$got/SHA256SUMS.txt" "$base/SHA256SUMS.txt" \
        && (cd "$got" && grep ' playlibre-web-player.tar.gz$' SHA256SUMS.txt | sha256sum -c --quiet -); then
        mkdir -p "$checkout/web/player"
        tar xzf "$got/playlibre-web-player.tar.gz" -C "$checkout/web/player"
        log "browser player from $player_tag"
        ready=yes
    else
        log "no browser player in $player_tag; Play in browser stays off"
    fi
    rm -rf "$got"
fi
if [ -n "$player_tag" ] && command -v jq >/dev/null; then
    curl -fsSL --retry 3 -H "Accept: application/vnd.github+json" "https://api.github.com/repos/$REPO/releases/tags/$player_tag" \
        | jq -c '{tag: .tag_name, assets: [.assets[] | {name, browser_download_url}]}' > "$checkout/web/release.json" \
        || rm -f "$checkout/web/release.json"
fi
done_as="$now"
case "$hub_on" in
    main-*)
        if [ "$ready" = no ]; then
            done_as="$now waiting"
            if [ -f /var/www/playlibre/player/playlibre_web_bg.wasm ]; then
                cp -a /var/www/playlibre/player "$checkout/web/player"
                log "no browser player for $now yet; keeping the one there is until its release is out"
            fi
        fi
        ;;
esac
log "putting $now online"
bash "$checkout/packaging/web/setup-site.sh" --from "$checkout/web" --no-check
echo "$done_as" > "$done_file"
log "the website is on $now"
