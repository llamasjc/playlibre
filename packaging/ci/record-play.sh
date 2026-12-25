#!/usr/bin/env bash
# Records which code runs while games are played, for a build tuned to it:
# record-play.sh <path to playlibre> <file to write>
#
# The app has to be built with `-C profile-generate`. It plays starter games
# under xvfb with Mesa's software Vulkan. The compiler matches the recording
# by function names that depend on the profile (`dist`) and the target, so it
# only fits builds with the same two.
set -euo pipefail
app="$1"
out="$2"
tools="$(rustc --print sysroot)/lib/rustlib/$(rustc --print host-tuple)/bin"
dir="$(mktemp -d)"
trap 'rm -rf "$dir"' EXIT
export HOME="$dir/home" LLVM_PROFILE_FILE="$dir/raw/%p-%m.profraw"
mkdir -p "$HOME" "$dir/raw"
unset XDG_CONFIG_HOME XDG_DATA_HOME
export PLAYLIBRE_NO_UPDATE=1 PLAYLIBRE_NO_COMMAND=1
WGPU_BACKEND="${WGPU_BACKEND:-vulkan}"
VK_ICD_FILENAMES="${VK_ICD_FILENAMES:-$(ls /usr/share/vulkan/icd.d/lvp_icd*.json | head -1)}"
export WGPU_BACKEND VK_ICD_FILENAMES

"$app" starters > "$dir/starters.json"
for name in "Battle royale" "Kart race"; do
  echo "== $name"
  python3 -c 'import json, sys; print(next(g["place"] for g in json.load(open(sys.argv[1])) if g["name"] == sys.argv[2]), end="")' \
    "$dir/starters.json" "$name" > "$dir/${name// /-}.lrx"
  timeout 600 xvfb-run -a -s "-screen 0 1280x720x24" "$app" bench "$dir/${name// /-}.lrx" \
    --levels 3,8 --seconds 15 --warm 20 --settle 1 --size 960x540 --out "$dir/bench.txt"
done
"$tools/llvm-profdata" merge -o "$out" "$dir"/raw/*.profraw
ls -lh "$out"
