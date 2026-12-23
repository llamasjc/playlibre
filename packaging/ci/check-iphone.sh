#!/usr/bin/env bash
# Type checks the iPhone app on Linux: check-iphone.sh [cargo check arguments]
#
# The real build needs a Mac, and GitHub has few of them, so a mistake only
# iPhones have would otherwise show up when a release is made. No C or C++ is
# compiled here: stand-ins for Apple's tools write empty files, which is
# enough for `cargo check`, since it never links.
set -euo pipefail
tools="$(mktemp -d)"
trap 'rm -rf "$tools"' EXIT
mkdir "$tools/bin" "$tools/sdk"
cat > "$tools/cc" <<'CC'
#!/usr/bin/env bash
while [[ $# -gt 0 ]]; do
  if [[ "$1" == -o ]]; then : > "$2"; fi
  shift
done
CC
cat > "$tools/ar" <<'AR'
#!/usr/bin/env bash
for a in "$@"; do if [[ "$a" == *.a ]]; then : > "$a"; fi; done
AR
cat > "$tools/bin/xcrun" <<XCRUN
#!/usr/bin/env bash
case "\$*" in
  *--show-sdk-path*) echo "$tools/sdk" ;;
  *--show-sdk-version*) echo 18.0 ;;
  *) exec "$tools/cc" "\$@" ;;
esac
XCRUN
chmod +x "$tools/cc" "$tools/ar" "$tools/bin/xcrun"
export PATH="$tools/bin:$PATH" IPHONEOS_DEPLOYMENT_TARGET=15.0
export CC_aarch64_apple_ios="$tools/cc" CXX_aarch64_apple_ios="$tools/cc" AR_aarch64_apple_ios="$tools/ar"
cargo check --locked -p playlibre --bin playlibre --target aarch64-apple-ios "$@"
