# Releasing PlayLibre

`.github/workflows/release.yml` builds the PlayLibre app for every platform
and attaches the builds to a GitHub Release on every push to `main`, and
whenever a version tag is pushed.

| File | Platform | What's inside |
| --- | --- | --- |
| `playlibre-<version>-windows-x86_64-setup.exe` | Windows 10/11 (x86-64) | a setup wizard with the PlayLibre icon: Start menu and desktop shortcuts, PATH, `playlibre://` links, and an uninstaller in Settings > Apps |
| `playlibre-<version>-macos-universal.dmg` | macOS 11+ (Apple silicon and Intel) | `PlayLibre.app` with its icon, on a window that shows dragging it onto Applications |
| `playlibre-<version>-linux-x86_64.AppImage` | Linux (x86-64, glibc 2.35+) | the app for any distribution: make it executable and open it; it adds itself to the app menu with its icon |
| `playlibre-<version>-linux-x86_64.deb` | Debian and Ubuntu | the same app as a package, with its menu entry and icon (`sudo apt install ./…deb`, or open it in Software) |
| `playlibre-<version>-windows-aarch64-setup.exe` | Windows 11 on ARM | the same setup wizard, built for ARM (when that build worked) |
| `playlibre-<version>-linux-aarch64.AppImage`, `.deb` | Linux on 64-bit ARM (glibc 2.35+) | the same app for ARM Linux, such as a Raspberry Pi 4 or 5 on a 64-bit system (when that build worked) |
| `playlibre-hub-linux-x86_64` | Linux servers (x86-64) | the Hub on its own, for the official Hub server |
| `setup-hub.sh`, `update-hub.sh` | | set a Hub server up, and update it (see [OFFICIAL_HUB.md](OFFICIAL_HUB.md)) |
| `SHA256SUMS.txt` | | checksums of the files above |

Each installer holds a single program: the built-in pictures and starter games are compiled
into it, so nothing else needs to sit next to it.

## Publishing a release

1. Push to `main`.
2. That's all. The **Release** run of that push tags the commit with the
   version in `Cargo.toml` if that is newer than every release so far, and
   otherwise with the next patch version after the newest tag, then builds
   and publishes it. A commit that already has a tag isn't built again.

   Pushing a tag by hand still works the same way, for example to release a
   commit without changing `Cargo.toml`:

   ```sh
   git tag v0.1.0
   git push origin v0.1.0
   ```

3. Watch the **Release** run on the repository's Actions tab. It takes roughly
   15 to 30 minutes, mostly compiling Bevy. When it finishes, the release
   appears under **Releases** with all the files attached and notes generated
   from the commits since the previous tag.

A tag with a hyphen, such as `v0.2.0-beta.1`, is published as a pre-release.

The official Hub server picks up each new (non-pre-release) release within
about 10 minutes and updates itself.

## The Hub server

Every release also carries the Hub for servers, next to the app. The
official Hub server usually builds itself from `main` instead (see
[OFFICIAL_HUB.md](OFFICIAL_HUB.md)), so a Hub fix only needs a push to
`main`, not a release.

## Why releases take a while, and the cache

A full release compiles the whole engine (Bevy, physics, Luau) for Linux,
Windows, macOS (for Apple silicon and Intel, built side by side and joined
into one app), Android, iOS and the browser, with every optimisation on. Each
kind of build keeps what it compiled in one archive, through sccache (see
`.github/actions/rust`), so a release compiles only the crates that
changed and those built on them. A change under `vendor/bevy_ecs` or a new
Rust version compiles nearly everything again, once.

GitHub only lets a run use caches saved on `main`, not ones a tag saved, so a
tag pushed by hand restores the cache but doesn't save it. All caches together
get 10 GB; past that GitHub deletes those unused for longest. Keep an eye on
that when adding a job: one release and CI together save roughly 9 GB, and once
they don't fit, every release compiles everything again.

GitHub has few Macs to give, and a job that waits 15 minutes for one is
cancelled (`retry-release.yml` starts it again). So a release asks for as few
as it can: the job that finishes its half of the Mac app last also packs it.

To try the builds without publishing anything, open **Actions → Release → Run
workflow**. The files are attached to that run as downloadable artifacts.

If a release goes wrong, delete it and its tag on GitHub, fix the problem, and
push the tag again.

## Signing and stores

Each release signs and uploads what it has secrets for, and warns about the
rest. Add them under **Settings → Secrets and variables → Actions**.

| Secret | What it is |
| --- | --- |
| `SIGNPATH_API_TOKEN`, `SIGNPATH_ORGANIZATION_ID` | [SignPath](https://signpath.org) (free for open source), project `playlibre`, policy `release-signing`: signs the Windows installers |
| `MACOS_CERTIFICATE`, `MACOS_CERTIFICATE_PASSWORD` | Developer ID Application certificate as a base64 `.p12`, and its password |
| `APP_STORE_CONNECT_KEY`, `APP_STORE_CONNECT_KEY_ID`, `APP_STORE_CONNECT_ISSUER_ID` | App Store Connect API key (`.p8` text, App Manager role): notarizes the Mac app and uploads to TestFlight |
| `IOS_CERTIFICATE`, `IOS_CERTIFICATE_PASSWORD` | Apple Distribution certificate as a base64 `.p12`, and its password |
| `IOS_PROFILE` | App Store provisioning profile for `net.playlibre.app`, base64 |
| `ANDROID_KEYSTORE`, `ANDROID_KEYSTORE_PASSWORD`, `ANDROID_KEY_ALIAS`, `ANDROID_KEY_PASSWORD` | the Android release key (base64 `.jks`) |
| `PLAY_SERVICE_ACCOUNT` | Google Play service account JSON with release rights on `net.playlibre.app`: uploads the `.aab` to the internal track |
| `UPDATE_KEY` | signs `latest.json` for app updates |

`APPLE_ID`, `APPLE_TEAM_ID` and `APPLE_APP_PASSWORD` still notarize instead
when there is no API key.

The first `.aab` has to be uploaded by hand in the Play Console, with Play App
Signing using the existing Android key, and the app has to exist in App Store
Connect before TestFlight accepts a build.

## Not done yet

- The ARM builds for Linux and Windows haven't been tried on ARM hardware
  yet. ARM copies update only to ARM builds
  (`windows-aarch64`, `appimage-aarch64` and `deb-aarch64` in
  `latest.json`).

## Nothing changes until a release is finished

The release is made as a draft, every file is put on it, and only then is it
published, in one step. Until then the website's Download page, the app's
download links and Hub servers keep using the release before it, so a
half-finished release is never what anyone gets. If any build fails or a
file is missing, nothing is published at all.

GitHub sometimes has no Mac free and cancels those builds before they begin.
The **Retry release** workflow then starts them again, up to four times, as
long as no newer Release run exists.

## The `playlibre` command

Each installer makes `playlibre` in a terminal open the app: the Windows
installer adds the app's folder to the user's PATH, the `.deb` puts it in
`/usr/bin`, and the AppImage links itself into `~/.local/bin` the first time
it opens (adding that folder to PATH in `~/.bashrc`, `~/.zshrc` or
`~/.profile` if needed). A Mac app
dragged to Applications links itself when it first opens (into
`/usr/local/bin` if that's writable, otherwise `~/.local/bin`), and **More
→ Add the playlibre command** on the home screen puts it in `/usr/local/bin`
with the Mac's password.

## The icon

`packaging/icons/playlibre.svg` is the app icon. The PNGs beside it
(`playlibre-<size>.png`) and `playlibre.ico` are made from it; after changing
it, render it at 1024 pixels and scale those down again. The `.ico` is built
into `playlibre.exe` (`crates/playlibre/build.rs`) and used by the Windows
setup wizard and its shortcuts; the Mac release makes `playlibre.icns` from
the PNGs; the AppImage and the `.deb` use the PNGs for the app menu. The Mac
disk image's window is `packaging/macos/dmg-background.svg` (with its PNGs),
and the Windows wizard's side pictures are `packaging/windows/wizard-*.bmp`.
