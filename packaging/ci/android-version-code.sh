#!/usr/bin/env bash
# Prints the Android version code for a release: android-version-code.sh <1.2.3>
#
# Android refuses to install an app over one with a higher code, and says
# "App not installed as package appears to be invalid". The code used to be
# the workflow's run number, which started again from 1 at 0.1.39, so phones
# with an older copy refused every newer one. It now comes from the version:
# major * 100000000 + minor * 10000 + patch (0.1.91 is 10091), which is above
# every run number and only goes up.
set -euo pipefail
version="${1:-}"
if [[ ! "$version" =~ ^([0-9]+)\.([0-9]+)\.([0-9]+)(-[0-9A-Za-z.-]+)?$ ]]; then
  echo "::error::Can't make an Android version code from '$version'" >&2
  exit 1
fi
major=$((10#${BASH_REMATCH[1]})) minor=$((10#${BASH_REMATCH[2]})) patch=$((10#${BASH_REMATCH[3]}))
# Google Play takes codes up to 2100000000.
if ((major > 20 || minor > 9999 || patch > 9999)); then
  echo "::error::$version is too big for an Android version code" >&2
  exit 1
fi
echo $((major * 100000000 + minor * 10000 + patch))
