#!/bin/bash
# Build MeshCore's companion firmware with the board inside.
#
#   ./build.sh esp32|nrf52 [work folder]
#
# Needs git and PlatformIO (pio). For nrf52 also
# `rustup target add thumbv7em-none-eabihf`, and for esp32 Espressif's Rust
# compiler: `cargo install espup && espup install`, or point ESP_RUST at it.
set -euo pipefail

# The version of MeshCore this is known to work with. Nothing of MeshCore is
# kept here: to move on, change this line. MESHCORE=origin/main tries the newest.
MESHCORE=${MESHCORE:-0ec9083}
HERE=$(cd "$(dirname "$0")" && pwd)
CHIP=${1:-}
WORK=${2:-$HERE/build}
ESP_RUST=${ESP_RUST:-$HOME/.rustup/toolchains/esp}
case $CHIP in
  esp32) RADIOS="nanobbs_xiao_s3_wio nanobbs_repeater_xiao_s3_wio" ;;
  nrf52) RADIOS="nanobbs_wio_l1 nanobbs_repeater_wio_l1" ;;
  *) echo "usage: $0 esp32|nrf52 [work folder]" >&2; exit 2 ;;
esac
mkdir -p "$WORK"
WORK=$(cd "$WORK" && pwd)

if [ ! -d "$WORK/meshcore" ]; then
  git clone -q https://github.com/meshcore-dev/MeshCore.git "$WORK/meshcore"
fi
git -C "$WORK/meshcore" fetch -q origin
git -C "$WORK/meshcore" checkout -q -f --detach "$MESHCORE"

cd "$HERE/../board"
if [ "$CHIP" = esp32 ]; then
  TARGET=xtensa-esp32s3-none-elf
  PATH="$ESP_RUST/bin:$PATH" RUSTC="$ESP_RUST/bin/rustc" "$ESP_RUST/bin/cargo" rustc \
    --release -p glue --features large,updates --crate-type staticlib --target $TARGET \
    -Zbuild-std=core --target-dir "$WORK/rust"
else
  TARGET=thumbv7em-none-eabihf
  cargo rustc --release -p glue --features medium,flash --crate-type staticlib --target $TARGET \
    --target-dir "$WORK/rust"
fi

TO="$WORK/meshcore/variants/nanobbs"
mkdir -p "$TO/$CHIP"
cp "$HERE"/Bbs*.h "$HERE/partitions.csv" "$TO/"
cp "$HERE/nanobbs.ini" "$TO/platformio.ini"
cp "$WORK/rust/$TARGET/release/libglue.a" "$TO/$CHIP/"

# The only changes to MeshCore itself: which class sits on the USB port, and
# which packets a repeating board passes on
python3 - "$WORK/meshcore/examples/companion_radio" <<'PY'
import sys
def patch(name, flag, old, new):
    path = sys.argv[1] + "/" + name
    text = open(path).read()
    if flag in text:
        return
    if text.count(old) != 1:
        sys.exit(f"MeshCore's {name} has changed: update build.sh")
    open(path, "w").write(text.replace(old, f"#ifdef {flag}\n{new}#else\n{old}#endif\n"))
patch("main.cpp", "WITH_BBS", "  ArduinoSerialInterface usb_serial_interface;\n",
      "  #include <BbsInterface.h>\n  BbsInterface usb_serial_interface;\n")
patch("MyMesh.cpp", "BBS_REPEATS", "  return _prefs.isRepeatEn();\n",
      "  return bbsMayForward(packet, self_id);\n")
patch("MyMesh.h", "BBS_REPEATS", "#include <Mesh.h>\n", "#include <Mesh.h>\n#include <BbsRepeat.h>\n")
PY

cd "$WORK/meshcore"
# ESP32: firmware.bin is for updates, firmware-merged.bin is everything, for a
# new board. nRF52: firmware.uf2 is for both
STEP=$([ "$CHIP" = esp32 ] && echo mergebin || echo create_uf2)
jobs=()
for radio in $RADIOS; do
  pio run -t "$STEP" -e "$radio" & jobs+=($!)
done
for job in "${jobs[@]}"; do wait "$job"; done
for radio in $RADIOS; do
  ls -l "$WORK/meshcore/.pio/build/$radio"/firmware*.{bin,uf2} 2>/dev/null || true
done

# The nRF52840 has no extra RAM. What is left over is for MeshCore's own needs
# while running: about 20 KB, so this leaves plenty
if [ "$CHIP" = nrf52 ]; then
  NM="${PLATFORMIO_CORE_DIR:-$HOME/.platformio}/packages/toolchain-gccarmnoneeabi/bin/arm-none-eabi-nm"
  for radio in $RADIOS; do
    "$NM" "$WORK/meshcore/.pio/build/$radio/firmware.elf" | python3 -c '
import sys
at = {name: int(where, 16) for where, _, name in (line.split() for line in sys.stdin if len(line.split()) == 3)}
free = at["__HeapLimit"] - at["__HeapBase"]
print(f"{sys.argv[1]}: {free} bytes of memory left")
sys.exit(free < 36_000)' "$radio"
  done
fi
