# Plan

| | Status |
|---|---|
| The board: rooms, mail, approval, bans, network report | done |
| On Linux too, without an OS library, locked down with seccomp | tested in virtual machines |
| Inside the XIAO ESP32-S3 | starts and runs in an emulator, needs a real board |
| The same, also passing on other people's messages | builds, needs a real board |
| Updates over Wi-Fi, going back if the new version fails | keeping a good version and dropping a bad one tested in an emulator; the upload needs a real board |
| 8,192 messages in the radio, using its extra RAM and 4.1 MB of flash | tested in an emulator |
| Repeater names in `MESH` | next |
| Moving a board from NanoBBS to MicroBBS | next |

## A board that is also a repeater

MeshCore's repeater firmware has no chat, and the app only offers a login for
it. So NanoBBS starts from the companion firmware, which people can message,
and adds the repeater's rules for passing packets on, with its default
settings. Compared with a real repeater it has no remote administration, no
regions and no neighbour list, and it shows up as a contact, not a repeater.

MeshCore's own room server is the closest relative: its documentation calls it
"a simple BBS server". It keeps the last 32 posts in memory and sends them to
people who log in. It has one room and no private mail.

## Never on the internet

For a while NanoBBS called a website once a day for news and the time, and
could publish statistics. That was removed: a board that works without the
internet is easier to explain than one that mostly does. Publishing belongs on
the Pi, which is usually online anyway.

Updates stay. The radio opens its own Wi-Fi network for ten minutes when the
sysop sends `.UP`. New firmware runs on trial: if the board isn't running after
a minute, the chip restarts at three minutes with the old version.

## Room on the XIAO

| Of 8 MB flash | MeshCore | NanoBBS |
|---|---|---|
| Each of the two firmware slots | 3.2 MB | 1.9 MB |
| Files | 1.5 MB | 4.1 MB |

The board's data (131 KB) lives in the 8 MB of extra RAM. A microSD module
would fit on the same SPI pins as the radio (D8, D9, D10) plus one free pin,
but nothing needs it yet.

## Known limits

- Receipts that the radio sends by itself are not counted as airtime. On a
  repeating board, neither are other people's messages.
- Repeaters are counted by the first byte of their ID, which can be shared,
  and adverts are not checked for forgery.
- Inside the radio, tidying the log restarts it, when the log fills half the
  space.
