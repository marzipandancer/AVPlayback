#!/bin/bash
# build.sh : pack the plugin folder into the file Stream Deck installs.
#
# Double-click the result to install it (Stream Deck asks first). No
# Marketplace involved. Uses Elgato's own packer, which validates the
# plugin first; without network access it falls back to a plain zip, which
# is what a .streamDeckPlugin file is.
set -eu
cd "$(dirname "$0")"
NAME=com.avplayback.streamdeck
node --check "$NAME.sdPlugin/bin/plugin.js"
rm -f "$NAME.streamDeckPlugin"
if npx -y @elgato/cli@latest pack "$NAME.sdPlugin" --force --no-update-check --output . ; then
  :
else
  echo "Elgato's packer was not available: zipping instead."
  zip -qr -X "$NAME.streamDeckPlugin" "$NAME.sdPlugin" -x "*.DS_Store" -x "*/logs/*"
fi
ls -l "$NAME.streamDeckPlugin" | awk '{print "built " $9 " (" $5 " bytes)"}'
