# NanoBBS

A bulletin board that lives inside a [MeshCore](https://meshcore.io) radio:
rooms and private mail for a town, over LoRa. No computer, no internet. People
use it by messaging it from the MeshCore app they already have.

**[Try it in your browser](https://meshbbs.org/#try)** or
**[install it](https://meshbbs.org/#install)**.

It has not been tried on a real radio yet. The ESP32 firmware ran in an emulator
with a simulated radio. Of the nRF52840 firmware, only the board itself did.

| | Seeed XIAO ESP32-S3 with Wio-SX1262 | Seeed Wio Tracker L1 (nRF52840) |
|---|---|---|
| Members, rooms | 250 and 16 | 250 and 16 |
| Messages | the latest 8,192 | the latest 4,096 |
| Memory for the board | 131 KB of the extra RAM | 82 KB of the 256 KB |
| Where it keeps them | a file, 4.1 MB of flash | a flash chip of its own, 2 MB |
| Can also be a repeater | yes, as a second firmware | yes, as a second firmware |
| Updates | over a Wi-Fi network of its own, going back by itself if the new version fails | over USB |

It also runs on Linux, as a single 36 KB file.

It has sisters: [MicroBBS](https://github.com/meshbbs/meshbbs-micro) for a
Raspberry Pi, and [MiniBBS](https://github.com/meshbbs/meshbbs-mini), planned.

## What is here

- [board/](board): the whole board, in Rust. No heap, no operating system, no
  `unsafe`, and it doesn't link if any line could panic. Comes in three sizes,
  and can write to a file or straight to a flash chip
- [firmware/](firmware): puts it inside MeshCore's own firmware
- [docs/PLAN.md](docs/PLAN.md): what is done, what is next, known limits

## Staying close to MeshCore

This is not a fork, and no MeshCore code is kept here. `firmware/build.sh`
downloads a fixed version of MeshCore, changes three short lines and adds our
files. To move to a newer version, change the version in that script. Every
Monday the automatic build tries the newest MeshCore, so we notice early if
something no longer fits.

## Build and test

```sh
cd board
cargo test && cargo test --features medium && cargo test --features large
cargo build --release --features large,contact --target aarch64-unknown-none
RUSTC_BOOTSTRAP=1 cargo build --release --features large,contact \
  --target armv6-none-eabihf -Zbuild-std=core \
  -Zbuild-std-features=compiler-builtins-mem
# For the website
cargo rustc --release -p glue --crate-type cdylib \
  --target wasm32-unknown-unknown -- -C link-arg=-zstack-size=16384
# The firmware, as a board and as a board with repeater. Needs PlatformIO
../firmware/build.sh esp32    # and `espup install`
../firmware/build.sh nrf52    # and `rustup target add thumbv7em-none-eabihf`
```

## On a Wio Tracker L1

1. If you have used the radio before, write down its contacts and channels: they
   will be gone. Save its identity key too, in case that goes as well.
2. Attach the antenna. Plug the radio into a computer and press its reset button
   twice, quickly. It appears as a USB drive.
3. Copy `nanobbs-wio-l1.uf2` from
   [the latest release](https://github.com/meshbbs/meshbbs-nano/releases/latest)
   onto that drive, or `nanobbs-repeater-wio-l1.uf2` if it should also pass on
   other people's messages. The radio restarts by itself.
4. [Set it up](https://meshbbs.org/#setup) like any other.

An update works the same way, and keeps the messages. To remove NanoBBS, install
any firmware from the [MeshCore flasher](https://flasher.meshcore.io).

Pushing a tag like `v0.2.0` builds everything and publishes a release.

## License

[AGPL-3.0-or-later](LICENSE). An independent project, not part of MeshCore,
which is under the MIT license. The licenses of everything in the firmware
come with each release.
