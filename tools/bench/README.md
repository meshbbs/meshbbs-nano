# What the board costs a radio

While the board works, the radio's own program waits, and a repeater hears nothing. So what
counts most is the longest call.

    python3 tools/bench/bench.py             # three boards: a family, a village, everything full
    python3 tools/bench/bench.py --only full --profile    # and which functions take the time

It runs the board as built for the nRF52840 on an emulated Cortex-M4, and counts instructions.
The milliseconds are estimated from that and from what is read from the chip. They leave out
the time the chip needs to write and erase, and have not been compared with a real radio yet.

A full board has 250 accounts and 4,095 messages, 2,500 of them private and 1,000 on #Public.
On 2026-12-30 this is what the first look at it changed:

| Everything full | Before | After |
|---|--:|--:|
| After somebody logs in or writes, longest call | 567 ms | 2 to 8 ms |
| Start | 3,300 ms | 430 ms |
| Tidying up, once in a few thousand messages | 20,000 ms | 2,500 ms |
| An app asks about 8 days of #Public | 830 ms | 460 ms, then 0.1 ms |
| A sketch of one day | 900 ms | 240 ms |

What it was:

- After each message, all messages were searched for each account. Now the board remembers the
  newest number of each room and mailbox.
- For each record of 40 bytes, 1 KB was read up to three times, and tidying wrote each one
  alone. Now it reads what it needs, and writes whole pages.
- Checksums and hashes were calculated bit by bit, or moved their data around.
