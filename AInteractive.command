#!/bin/zsh
set -eu
cd "${0:A:h}"
app=target/debug/bundle/macos/AInteractive.app
if [[ ! -d "$app" ]]; then
  bash scripts/desktop-mac.sh
fi
exec /usr/bin/open "$app"
