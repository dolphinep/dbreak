#!/bin/sh
# Renders banner.html to the README banners and the GitHub social preview.
# Needs Google Chrome (or CHROME=/path/to/chromium). Run from anywhere.
set -eu
here="$(cd "$(dirname "$0")" && pwd)"
chrome="${CHROME:-/Applications/Google Chrome.app/Contents/MacOS/Google Chrome}"
shot() { # kind theme width height out
  "$chrome" --headless=new --disable-gpu --hide-scrollbars --force-device-scale-factor=2 \
    --window-size="$3,$4" --virtual-time-budget=3000 \
    --screenshot="$here/$5" "file://$here/banner.html?kind=$1&theme=$2" >/dev/null 2>&1
  echo "$5"
}
shot banner dark 1280 400 banner-dark.png
shot banner light 1280 400 banner-light.png
shot social dark 1280 640 social-preview.png
