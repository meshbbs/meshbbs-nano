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
| After somebody logs in or writes, longest call | 567 ms | 4 to 8 ms |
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

## How many people fit

The processor isn't the limit, the airtime is. The board sends at most 1% of the time, about
1,000 messages of the usual length a day (at 62.5 kHz and SF8). A post in a private room goes to
every user, so it counts once for each of them.

    cd board && cargo test --release --features medium five_days -- --ignored --nocapture

Simulated: five days, with everybody in one private room and writing between 7 and 23 o'clock.

| People | Posts each a day | Private each a day | Sent a day | Private: 95% within | Posts: 95% within | Arrived | Refused, board full |
|---|--:|--:|--:|--:|--:|--:|--:|
| 5 | 6 | 2 | 130 | 0 min | 0 min | 100% | 0 |
| 5, 30% switched off | 6 | 2 | 150 | 3 h | 3 h | 100% | 0 |
| 10 | 6 | 2 | 560 | 0 min | 0 min | 100% | 0 |
| 15 | 3 | 2 | 660 | 1 min | 51 min | 100% | 0 |
| 20 | 2 | 2 | 791 | 1 min | 3 h | 98% | 0 |
| 20 | 6 | 2 | 1016 | 1 min | 62 h | 43% | 0 |
| 40 | 6 | 2 | 1015 | 2 min | 98 h | 10% | 0 |
| 100 | 0 | 3 | 300 | 0 min | - | 100% | 0 |
| 240 | 0 | 1 | 240 | 0 min | - | 100% | 0 |
| 240 | 0 | 3 | 500 | 4 h | - | 100% | 1100 |

- With "switched off", the time counts from when somebody switches the radio on.
- When there is more than fits, private messages go first. Nothing is lost: posts wait on the
  board, and everybody can read them there.
- In the last line nobody ever deletes a private message, so after three days the board has its
  2,500 and refuses more. Whoever writes is told so.
