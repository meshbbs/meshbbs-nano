#!/bin/bash
# Build MeshCore's companion firmware with the board inside.
#
#   ./build.sh [work folder]
#
# Needs git, PlatformIO (pio) and Espressif's Rust compiler. Get that with
# `cargo install espup && espup install`, or point ESP_RUST at its folder.
set -euo pipefail

# The version of MeshCore this is known to work with. Nothing of MeshCore is
# kept here: to move on, change this line. MESHCORE=origin/main tries the newest.
MESHCORE=${MESHCORE:-0ec9083}
HERE=$(cd "$(dirname "$0")" && pwd)
WORK=${1:-$HERE/build}
ESP_RUST=${ESP_RUST:-$HOME/.rustup/toolchains/esp}
mkdir -p "$WORK"
WORK=$(cd "$WORK" && pwd)

if [ ! -d "$WORK/meshcore" ]; then
  git clone -q https://github.com/meshcore-dev/MeshCore.git "$WORK/meshcore"
fi
git -C "$WORK/meshcore" fetch -q origin
git -C "$WORK/meshcore" checkout -q -f --detach "$MESHCORE"

cd "$HERE/../board"
PATH="$ESP_RUST/bin:$PATH" RUSTC="$ESP_RUST/bin/rustc" "$ESP_RUST/bin/cargo" rustc \
  --release -p glue --features large,updates --crate-type staticlib --target xtensa-esp32s3-none-elf \
  -Zbuild-std=core --target-dir "$WORK/rust"

TO="$WORK/meshcore/variants/nanobbs"
mkdir -p "$TO"
cp "$HERE/BbsInterface.h" "$HERE/BbsRepeat.h" "$HERE/BbsUpdate.h" "$HERE/partitions.csv" "$TO/"
cp "$HERE/nanobbs.ini" "$TO/platformio.ini"
cp "$WORK/rust/xtensa-esp32s3-none-elf/release/libglue.a" "$TO/"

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
# firmware.bin is for updates. firmware-merged.bin is everything, for a new board
pio run -t mergebin -e nanobbs_xiao_s3_wio & board=$!
pio run -t mergebin -e nanobbs_repeater_xiao_s3_wio & repeater=$!
wait $board
wait $repeater
ls -l "$WORK"/meshcore/.pio/build/nanobbs*/firmware*.bin
