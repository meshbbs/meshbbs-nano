# NanoBBS

A bulletin board that lives inside a [MeshCore](https://meshcore.io) radio:
rooms and private mail for a town, over LoRa. No computer, no internet. People
use it by messaging it from the MeshCore app they already have.

**[Try it in your browser](https://meshbbs.github.io/#try)** or
**[install it](https://meshbbs.github.io/#install)**.

It has not been tried on a real radio yet, only in an ESP32 emulator with a
simulated radio.

| | |
|---|---|
| Runs on | Seeed XIAO ESP32-S3 with Wio-SX1262. Also on Linux, as a 24 KB file |
| Members, rooms, messages | 250, 16, and the latest 8,192 |
| Memory | 131 KB, all of it reserved when compiling |
| Can also be a repeater | yes, as a second firmware |
| Updates | over a Wi-Fi network of its own, going back by itself if the new version fails |

It has sisters: [MicroBBS](https://github.com/meshbbs/meshbbs-micro) for a
Raspberry Pi, and [MiniBBS](https://github.com/meshbbs/meshbbs-mini), planned.

## What is here

- [board/](board): the whole board, in Rust. No heap, no operating system, no
  `unsafe`, and it doesn't link if any line could panic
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
cargo test && cargo test --features large
cargo build --release --features large --target aarch64-unknown-none
RUSTC_BOOTSTRAP=1 cargo build --release --features large \
  --target armv6-none-eabihf -Zbuild-std=core \
  -Zbuild-std-features=compiler-builtins-mem
# For the website
cargo rustc --release -p glue --crate-type cdylib \
  --target wasm32-unknown-unknown -- -C link-arg=-zstack-size=16384
# Both ESP32 firmwares: needs PlatformIO and `espup install`
../firmware/build.sh
```

Pushing a tag like `v0.2.0` builds everything and publishes a release.

## License

[AGPL-3.0-or-later](LICENSE). An independent project, not part of MeshCore,
which is under the MIT license. The licenses of everything in the firmware
come with each release.
