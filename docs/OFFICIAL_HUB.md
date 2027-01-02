# Running the official Hub

PlayLibre works best with **one Hub everyone uses**: one place for accounts,
friends, published games, the catalog and server lists. Whoever runs that Hub
owns it. A fork runs its own and points its copies of the app at it.

PlayLibre's official Hub is `https://hub.playlibre.net` (`OFFICIAL_HUB` in
`crates/playlibre-hub/src/lib.rs`). An app built with an empty
`PLAYLIBRE_OFFICIAL_HUB=` runs a small Hub of its own instead.

## 1. A server and a domain

Any small Ubuntu server works (1 CPU and 1 GB of memory is plenty to start).
Point a name at it with an `A` record, such as `hub.playlibre.net` →
the server's IPv4 address.

## 2. Set it up with one script

The server builds the Hub itself from the repository's `main` branch, so a
change only has to be pushed, with no release to wait for. On the server:

```sh
git clone https://github.com/<owner>/<repo>.git ~/playlibre
sudo bash ~/playlibre/packaging/hub/setup-hub.sh --repo <owner>/<repo> --domain hub.playlibre.net --from-source
```

The first build takes a few minutes (it installs Rust for your user the
first time). The script installs the Hub as a service that starts on boot
and restarts whenever it stops, puts Caddy in front of it for HTTPS (each
site has its own file in `/etc/caddy/sites`, so a website can sit beside
it), opens only SSH, HTTP and HTTPS in the firewall, and backs the database
up every night (the last 14 are kept in `/var/lib/playlibre/backups`).

For a private repository, add `--token <a token that can read it>`.

### Updates

Every 10 minutes the server looks at `main` on GitHub. When it has changed
and nobody is playing (or after 6 hours of waiting),
it builds it in `~/playlibre`, backs the database up
(`backups/before-main-<commit>.sqlite.zst`), sets itself up again with that
version's own `setup-hub.sh`, and checks the Hub answers. If it doesn't
within 30 seconds, the old Hub goes back and that version is tried again an hour later.
`~/playlibre` always matches `main`, so don't keep changes of your own there.

- Update now: `sudo playlibre-hub-update --now`
- Update on every push and release: add a webhook on GitHub (**Settings →
  Webhooks → Add webhook**) with payload URL `https://hub.playlibre.net/github`,
  content type `application/json`, the secret from
  `sudo cat /etc/playlibre/github.conf` (after `=`), and the **Pushes** and
  **Releases** events.
- What happened: `journalctl -u playlibre-hub-update -n 30`
- Settings (domain, repository, token, how it updates): `/etc/playlibre/hub.conf`

#### Or from GitHub releases

To install only releases instead (built by GitHub, checked against each
release's `SHA256SUMS.txt`, nothing to build on the server; see
[RELEASING.md](RELEASING.md)), run `sudo playlibre-hub-update --from-releases`.
`sudo playlibre-hub-update --from-source` switches back. A fresh server can
also start from a release:

```sh
curl -fsSLO https://github.com/<owner>/<repo>/releases/latest/download/setup-hub.sh
curl -fsSLO https://github.com/<owner>/<repo>/releases/latest/download/update-hub.sh
sudo bash setup-hub.sh --repo <owner>/<repo> --domain hub.playlibre.net
```

### Email codes

New accounts give an email, and the Hub mails them a 6-digit code to prove
it's theirs (older accounts are asked to add one). Emails are private: only
the account's owner sees theirs. The Hub sends mail through any SMTP
provider; [Resend](https://resend.com) is free for 3,000 mails a month:

1. Make a Resend account, open **Domains → Add domain** and add
   `playlibre.net`.
2. Add the DNS records it shows at your domain's DNS provider (an `MX` and
   a `TXT` for SPF on `send.playlibre.net`, and a `TXT` for DKIM on
   `resend._domainkey.playlibre.net`). Adding a DMARC record too helps mail
   land in inboxes: `TXT` on `_dmarc.playlibre.net` with
   `v=DMARC1; p=none;`. Wait until Resend says the domain is verified.
3. Open **API Keys → Create API key** (sending access is enough).
4. On the server, put the key in `/etc/playlibre/mail.conf`:

   ```sh
   sudo tee /etc/playlibre/mail.conf >/dev/null <<'EOF'
   PLAYLIBRE_SMTP_HOST=smtp.resend.com
   PLAYLIBRE_SMTP_PORT=587
   PLAYLIBRE_SMTP_USER=resend
   PLAYLIBRE_SMTP_PASSWORD=re_your_key_here
   PLAYLIBRE_MAIL_FROM=PlayLibre <no-reply@playlibre.net>
   EOF
   sudo chmod 600 /etc/playlibre/mail.conf
   sudo systemctl restart playlibre-hub
   journalctl -u playlibre-hub -n 5
   ```

   The log says `Mailing email codes through smtp.resend.com:587`. Any
   other provider works the same way with its own SMTP settings. Until mail
   is set up, the Hub keeps the emails people give but sends no codes, and
   doesn't insist on one.

### Messages

Friends can message each other. Bad words are masked on the Hub. To also
check every message with OpenAI's free moderation API, add
`PLAYLIBRE_MODERATION_KEY=sk-...` to `/etc/playlibre/mail.conf` and restart
the Hub. Reported messages show in `playlibre-hub reports`;
`playlibre-hub remove message <id>` deletes one.

### Push notifications

Phones get friend requests, messages and news of followed games.

- **Android:** in the [Firebase console](https://console.firebase.google.com), add an
  Android app `net.playlibre.app`, download `google-services.json` and save it as the
  `GOOGLE_SERVICES_JSON` repository secret. Then **Project settings → Service
  accounts → Generate new private key**, copy it to `/etc/playlibre/firebase.json`.
- **iPhone:** in the Apple developer site, turn on **Push Notifications** for
  `net.playlibre.app` and make the `IOS_PROFILE` provisioning profile again. Under
  **Keys**, make a key with **Apple Push Notifications service**, copy the `.p8`
  to `/etc/playlibre/apns.p8`, and note its key id and your team id.

Then `sudo chown playlibre /etc/playlibre/firebase.json /etc/playlibre/apns.p8`,
`sudo chmod 600` them, add to `/etc/playlibre/mail.conf` and restart the Hub:

```sh
PLAYLIBRE_FCM_KEY=/etc/playlibre/firebase.json
PLAYLIBRE_APNS_KEY=/etc/playlibre/apns.p8
PLAYLIBRE_APNS_KEY_ID=ABC123DEFG
PLAYLIBRE_APNS_TEAM_ID=ABCDE12345
```

### Buying Credits

Players buy Credits with Stripe Checkout. Until it is set up, the Hub sells none.

1. Make a [Stripe](https://stripe.com) account and finish **Activate payments**.
2. Open **Developers → API keys** and copy the secret key (`sk_live_...`).
3. Open **Developers → Webhooks → Add endpoint**, use
   `https://hub.playlibre.net/stripe`, and pick the events
   `checkout.session.completed`, `checkout.session.async_payment_succeeded`,
   `charge.refunded` and `charge.dispute.created`. Copy its signing secret
   (`whsec_...`).
4. Add both to `/etc/playlibre/mail.conf` and restart the Hub:

   ```sh
   PLAYLIBRE_STRIPE_KEY=sk_live_...
   PLAYLIBRE_STRIPE_WEBHOOK_SECRET=whsec_...
   ```

Refunds and disputes take the Credits back. The Android app sells none:
Google Play requires Play Billing for that.

### Game servers

The Hub runs the games players join, on its own computer. Pressing **Play**
on a game asks the Hub for a server: it puts the player on the fullest of
its servers for that game that still has room, or starts a new one
(`playlibre server --game <id>`) and the app waits a
few seconds for it. When a server fills up the Hub starts the next one early,
and each server stops on its own once nobody has been in it for two minutes.
Players join friends' servers first.

The setup script turns this on: it installs the game server as
`/usr/local/bin/playlibre`, and opens UDP ports 7500 and up so players connect straight to the server
instead of through a relay. The settings are in `/etc/playlibre/hub.conf`:

| Setting | What it does |
| --- | --- |
| `GAME_SERVERS` | `yes`, or `no` to leave hosting to players |
| `MAX_GAME_SERVERS` | the most at once (default 8); size it to the server's memory |
| `PLAYERS_PER_SERVER` | players on each one (default 12) |
| `FIRST_UDP_PORT` | the first UDP port (default 7500; two per server are opened) |

Change them, then `sudo playlibre-hub-update --now` (or run
`setup-hub.sh` again). Updating the Hub doesn't throw anyone out of a game:
running servers carry on, and new ones use the new version. Each server's
log is in `/var/lib/playlibre/game-servers/<game>.log`; `journalctl -u
playlibre-hub` says when servers start and stop. If your provider has a
firewall of its own, open the same UDP ports there too.

#### Regions

Other computers can run game servers for the Hub. Set
`PLAYLIBRE_REGION_TOKEN=<token>` in `/etc/playlibre/mail.conf` and
`REGION=<name>` in `hub.conf`, then on each other computer:

```sh
curl -fsSLO https://raw.githubusercontent.com/llamasjc/playlibre/main/packaging/hub/setup-region.sh
sudo bash setup-region.sh --hub https://hub.playlibre.net --name <name> --token <token>
```

The app pings every region and Play sends the player to the closest one
with room.

A region with its own name can run a relay too: point the name at it and
add `--domain relay-eu.playlibre.net`. Apps then use the closest relay.

The game server is the app built without graphics, sound or windows:

```sh
cargo build --release -p playlibre --no-default-features
```

It needs no graphics or sound libraries, to build or to run. Releases carry
it as `playlibre-server-<system>` (Linux, Windows and macOS, x86_64 and ARM).

When a game's script calls `TeleportService:ReserveServer`, its server
reserves the code on the Hub (`POST /reserve`). Play starts a server for a
code only once one of that game's servers has reserved it, so nobody can
start servers with codes they made up. Codes nobody uses for 30 days are
forgotten.

### The relay

Players join community servers (ones other players run) through a relay
the Hub runs, so the host only ever sees the relay's address, never the
player's. The setup script turns it on (`RELAY=yes` in
`/etc/playlibre/hub.conf`): the Hub runs it on `127.0.0.1:7432` and Caddy
passes `https://<domain>/relay` on to it, so it needs no extra domain,
certificate or open port. The Hub tells apps about it on its `/` page, and
they use it first, with iroh's public relays after it.

What goes through it is encrypted end to end between player and host, and
it keeps nothing. Each player may send up to 2 MB a second through it.
Players can turn private joining off under Profile, except players under 13,
who always go through it on servers other players run. Turn the relay off
with `RELAY=no` and `sudo playlibre-hub-update --now`; apps then fall back
to iroh's public relays, which also keep addresses private, but are
rate-limited and meant for testing.

### Backups and alerts

```sh
sudo bash setup-hub.sh --backup-to <rclone remote>:<folder> --ping-url <url> \
    --alert-email <address> --alert-webhook <url>
```

The database is backed up every 6 hours and 14 days are kept. Each backup
is checked with `PRAGMA integrity_check`. `--backup-to` also copies each one
and `hub.key` with rclone (set the remote up with
`sudo rclone config --config /etc/playlibre/rclone.conf`; a `crypt` remote
keeps them encrypted).

| Command | What it does |
| --- | --- |
| `sudo playlibre-hub-backup` | Backs up now |
| `sudo playlibre-hub-backup list` | Lists backups, here and offsite |
| `sudo playlibre-hub-backup restore <name\|latest>` | Restores one, and puts the old data back if the Hub doesn't answer |

On a new server, run `setup-hub.sh` with the same `--backup-to`, then
`restore <name>`: it fetches the backup and `hub.key`.

Every 5 minutes the server checks the Hub, HTTPS, the relay, the disk,
the last backup and each region. `--ping-url` calls a Healthchecks.io,
Uptime Kuma or Better Stack push URL when all is well and `<url>/fail`
when not. `--alert-email` (through the mail settings) and `--alert-webhook`
(Discord or Slack) get a message when something breaks and when it is
fixed, and when a backup or update fails. `sudo playlibre-hub-check` runs
the checks now.

### Owners

Owners need two-step sign-in on to moderate, see stats or make limited
items. Players get an email when they sign in from a new address.

### Sales tax and VAT

`PLAYLIBRE_STRIPE_TAX=1` turns on Stripe Tax for Credits (turn it on in
Stripe too, with your registrations); `PLAYLIBRE_STRIPE_TAX_CODE` sets the
product's tax code. `PLAYLIBRE_STRIPE_TERMS=1` makes buyers accept the
Terms at checkout (set the Terms URL in Stripe's public details first).

### Picture checks

With `PLAYLIBRE_PHOTODNA_KEY` in `/etc/playlibre/mail.conf`, every uploaded
picture is checked with Microsoft PhotoDNA first. A match is refused, kept
encrypted as evidence, and its uploader banned; report it to NCMEC's
CyberTipline, then note the report number with `flagged reported`.

## 3. HTTPS and who is calling

Players' passwords never leave their computers, and every change is signed,
but HTTPS keeps what they browse private and stops anyone in between from
changing lists. The Hub runs with `--behind-proxy`: it listens only on the
server itself, and believes Caddy about who each player is, so rate limits
count each player on their own. Web pages may call the Hub too (it answers
CORS), so a website can show its lists.

## 4. Point the app at it

Set the address in `crates/playlibre-hub/src/lib.rs` (PlayLibre's is
`https://hub.playlibre.net`):

```rust
    None => Some("https://hub.playlibre.net"),
```

(or build with `PLAYLIBRE_OFFICIAL_HUB=https://hub.example.com`). Every copy
built from then on uses it: Online, accounts, friends, publishing and
`playlibre server`. Players can still type another Hub into Online, and
`PLAYLIBRE_HUB` still picks another one, for testing or a LAN party.

## 5. Give your account admin powers

Make an account in the app like anyone else, with any name you like. Then, on
the Hub's computer, make it an owner:

```sh
sudo playlibre-admin owner add <your name>
```

That's all it takes. Owners are the Hub's admins: their page says so, servers
they host show an **Admin** badge, and only their servers list as
**Official**. Nothing in PlayLibre is tied to any particular name.

Names are first come, first served, whatever the case, so make your
account (for example `Admin`) before you open the Hub to players. Accounts
are numbered in the order they joined: the first one is 0, the next 1, and
so on, and profile links use the number (`/accounts/0` on the Hub,
`playlibre.net/#/user/0` on the website). To start the numbers over on a Hub
nobody uses yet, stop it, delete its database and start it again:

```sh
sudo systemctl stop playlibre-hub
sudo rm /var/lib/playlibre/hub.sqlite
sudo systemctl start playlibre-hub
```

To run an official game server, start it with
`playlibre server game.lrx --official`. It prints its id. Add that id as an
owner too.

## Looking after it

All of these run on the Hub's server with the `playlibre-hub` program,
straight on its database, so no one can do them over the network (the
PlayLibre app itself can't run or look after a Hub):

| Command | What it does |
| --- | --- |
| `playlibre-hub accounts [search]` | Lists accounts, with owners, passwords and bans |
| `playlibre-hub owners` | Lists the owners |
| `playlibre-hub owner add\|remove <name or id>` | Adds or removes an owner |
| `playlibre-hub ban <name> [reason]` | Bans an account: it can't sign in, host, publish, share, report or befriend anyone, and its page, games and hats stop being listed |
| `playlibre-hub unban <name>` | Lets it back |
| `playlibre-hub verify\|unverify <name>` | Gives or takes away a verified badge |
| `playlibre-hub rename <name> <new name>` | Renames an account |
| `playlibre-hub reports` | Lists reported games and hats |
| `playlibre-hub clear <game\|item> <id>` | Lists a reported one again |
| `playlibre-hub remove <game\|item> <id>` | Takes one down for good |
| `playlibre-hub copyright [all]` | Lists copyright notices |
| `playlibre-hub copyright remove\|reject\|restore <id>` | Takes it down (a strike), rejects it, or puts it back 10 days after a counter notice; 3 strikes ban the account |
| `playlibre-hub flagged [all]` | Lists pictures PhotoDNA matched |
| `playlibre-hub flagged save <id> <file>` | Writes one out for the NCMEC report |
| `playlibre-hub flagged reported <id> <report number>` | Notes it was reported |
| `playlibre-hub tax <year>` | Cash outs paid that year with tax details, as CSV for 1099-NEC and 1042-S |
| `playlibre-hub data <name>` | Everything kept about an account, as JSON |
| `playlibre-hub close <name>` | Deletes an account and its data |

On a server set up with the script, run these as `sudo playlibre-admin …`
(for example `sudo playlibre-admin owner add <your name>`); elsewhere add
`--data <file>` to say where the Hub keeps its data.

Emails, two-step secrets and messages are encrypted with the key in
`hub.key` beside the data file. Keep it with your backups: without it they
can't be read.

## A server set up before the rename

PlayLibre was called Libroxel. `setup-hub.sh` no longer moves a server set
up under that name (with `/etc/libroxel`): it stops and says so. Move such
a server once with the script from just before support for the old names
ended, then run today's:

```sh
curl -fsSL https://raw.githubusercontent.com/llamasjc/playlibre/v0.1.19/packaging/hub/setup-hub.sh -o /tmp/setup-hub.sh
sudo bash /tmp/setup-hub.sh
```

The Hub's data moves to today's names by itself the first time it opens.
