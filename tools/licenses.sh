#!/bin/bash
# The licenses of everything inside the firmware, from a finished build:
#
#   tools/licenses.sh esp32|nrf52 firmware/build > THIRD-PARTY.txt
set -euo pipefail
CHIP=$1
WORK=$2/meshcore
echo "NanoBBS is free software under the AGPL 3.0: https://github.com/meshbbs/meshbbs-nano"
echo "The $CHIP firmware also contains the software below."
show() {
  printf '\n\n======== %s ========\n\n' "$1"
  cat "$2"
}
show "MeshCore" "$WORK/license.txt"
for dir in "$WORK"/.pio/libdeps/$([ "$CHIP" = esp32 ] && echo nanobbs_xiao_s3_wio || echo nanobbs_wio_l1)/*/; do
  name=$(basename "$dir")
  file=$(find "$dir" -maxdepth 2 -type f \( -iname 'license*' -o -iname 'copying*' \) | sort | head -1)
  if [ -n "$file" ]; then
    show "$name" "$file"
  else
    printf '\n\n======== %s ========\n\nSee its source: ' "$name"
    grep -hE '^(url|repository)=|"url"' "$dir/library.properties" "$dir/library.json" 2>/dev/null | head -1 || true
  fi
done
if [ "$CHIP" = esp32 ]; then
cat <<'END'


======== Arduino core for the ESP32 ========

LGPL 2.1 or later. Source: https://github.com/espressif/arduino-esp32
This firmware can be rebuilt with a changed version of it: see firmware/build.sh.


======== ESP-IDF and FreeRTOS ========

Apache License 2.0 and MIT. Source: https://github.com/espressif/esp-idf
END
else
cat <<'END'


======== Arduino core for Adafruit Bluefruit nRF52 boards ========

LGPL 2.1 or later, with TinyUSB (MIT), FreeRTOS (MIT), LittleFS (BSD 3-Clause)
and Nordic's nrfx (BSD 3-Clause). Source:
https://github.com/meshcore-dev/Adafruit_nRF52_Arduino
This firmware can be rebuilt with a changed version of it: see firmware/build.sh.


======== Nordic's library for the CryptoCell of the nRF52840 ========

Nordic 5-Clause License, for use on Nordic chips. It comes without source, as
part of the Arduino core above. MeshCore uses it for encryption.
END
fi
cat <<'END'


======== The Rust core library ========

Apache License 2.0 or MIT. Source: https://github.com/rust-lang/rust
END
