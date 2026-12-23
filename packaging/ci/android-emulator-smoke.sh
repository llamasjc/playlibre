#!/usr/bin/env bash
# android-emulator-smoke.sh <app.apk>: installs the app on the running
# emulator, opens it and checks that half a minute later it is still in
# front, drawing, with no crash in the log; then that it lives through a
# change of the phone's text size, and opens again after Android closed it.
set -euo pipefail
apk="$1"
package=net.playlibre.app
fail() { echo "::error::$1"; adb logcat -d -t 400 || true; exit 1; }
pid() { adb shell pidof "$package" | tr -d '\r' || true; }

# The app is in front, answers, and has nothing bad in the log. A running
# process alone says little: the app once froze a second after it opened, with
# its process still there.
alive() {
  local when="$1" front
  [[ -n "$(pid)" ]] || fail "$when: the app isn't running"
  front=$(adb shell dumpsys activity activities | grep -m1 -E "topResumedActivity|mResumedActivity" || true)
  [[ "$front" == *"$package"* ]] || fail "$when: the app isn't in front (${front:-nothing is})"
  adb logcat -d > logcat.txt
  if grep -qE "FATAL EXCEPTION|panicked at|Fatal signal|UnsatisfiedLinkError|ANR in $package" logcat.txt; then
    fail "$when: the app crashed, froze or failed to load"
  fi
  if grep -E "ERROR.*(pipeline_cache|wgpu|bevy_render|bevy_pbr)" logcat.txt; then
    fail "$when: the app can't draw something"
  fi
  # A key press is answered on the main thread; `input` returns at once, and
  # Android notes an app that hasn't answered within five seconds.
  adb shell input keyevent KEYCODE_SHIFT_LEFT
  sleep 8
  if adb logcat -d | grep -qE "ANR in $package|$package.* is not responding"; then
    fail "$when: the app doesn't answer"
  fi
}

adb wait-for-device
adb install -r "$apk"
adb logcat -c
adb shell am start -W -n "$package/.MainActivity"
sleep 30
adb logcat -d > logcat.txt
grep -E "RustStdoutStderr|playlibre|$package" logcat.txt | tail -n 80 || true
alive "30 seconds after it was opened"
adb shell screencap -p /sdcard/smoke.png && adb pull /sdcard/smoke.png smoke.png || true
first=$(pid)

echo "== a new text size"
adb shell settings put system font_scale 1.3
sleep 10
alive "after the text size changed"
adb shell settings put system font_scale 1.0
sleep 5
[[ "$(pid)" == "$first" ]] || fail "the app was started anew for a change of text size"

echo "== closed by Android and opened again"
adb shell am force-stop "$package"
sleep 2
adb shell am start -W -n "$package/.MainActivity"
sleep 20
alive "after it was opened again"
echo "The app opened and kept running."
