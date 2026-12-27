#!/bin/bash
# The licenses of everything inside the ESP32 firmware, from a finished build:
#
#   tools/licenses.sh firmware/build > THIRD-PARTY.txt
set -euo pipefail
WORK=$1/meshcore
echo "NanoBBS is free software under the AGPL 3.0: https://github.com/meshbbs/meshbbs-nano"
echo "The ESP32 firmware also contains the software below."
show() {
  printf '\n\n======== %s ========\n\n' "$1"
  cat "$2"
}
show "MeshCore" "$WORK/license.txt"
for dir in "$WORK"/.pio/libdeps/nanobbs_xiao_s3_wio/*/; do
  name=$(basename "$dir")
  file=$(find "$dir" -maxdepth 2 -type f \( -iname 'license*' -o -iname 'copying*' \) | sort | head -1)
  if [ -n "$file" ]; then
    show "$name" "$file"
  else
    printf '\n\n======== %s ========\n\nSee its source: ' "$name"
    grep -hE '^(url|repository)=|"url"' "$dir/library.properties" "$dir/library.json" 2>/dev/null | head -1 || true
  fi
done
cat <<'END'


======== Arduino core for the ESP32 ========

LGPL 2.1 or later. Source: https://github.com/espressif/arduino-esp32
This firmware can be rebuilt with a changed version of it: see firmware/build.sh.


======== ESP-IDF and FreeRTOS ========

Apache License 2.0 and MIT. Source: https://github.com/espressif/esp-idf


======== The Rust core library ========

Apache License 2.0 or MIT. Source: https://github.com/rust-lang/rust
END
