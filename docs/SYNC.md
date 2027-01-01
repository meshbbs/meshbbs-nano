# How an app gets its messages from the board

Agreed on 2026-12-30, being built. The mailbox (part 1) came first.

## In plain words

The app always says what it already has, and the board sends only the rest:

> "In Casa I have everything up to 118, and also 121 to 124. What am I missing?"
>
> "119, 120 and 125. Here they are."

- **The app says it every time, and the board remembers nothing about it.** If a
  packet gets lost, the app asks the same again. Nothing can come twice, nothing
  can be forgotten, and the board may restart in the middle.
- **A new phone, or the app installed again,** says "I have nothing". Private
  messages come first, then your rooms, the newest first. Older ones come when
  you scroll up.
- **What arrived by itself isn't sent again.** The board only sends a short
  fingerprint for it. If the app doesn't know that one, it asks for the text.
- **Channels** go day by day. Your own radio hears most of it, so the app asks for
  the gaps only, and never again about a day that is complete. That works for #Public
  and for channels of your own. In the normal MeshCore app they are channels like any
  other, only without the gaps filled in.
- **It works with any radio that has MeshCore's normal firmware,** because the
  radio only passes these packets on.

What it costs, at SF8 / 62.5 kHz, in direct reach (calculated, not measured):

| | On the air |
|---|---|
| "Anything new?" "No." | about 1 second |
| A normal day: 10 new messages | about 10 seconds |
| New phone: the newest 50 | about 45 seconds |
| After that, because the board keeps to 1% | about 50 messages an hour |

## Decided by Luca on 2026-12-30

1. **Private messages** never expire. There is space for 800 for each account and
   2,500 on the whole board (first 300 and 1,000, raised the same day). When it is
   full, the sender hears "mailbox full", and nothing is dropped silently.
2. **Rooms** keep their messages for 90 days, and a log of #Public for 7, each
   within its own share of the chip.
3. **A lost radio:** the sysop moves its account to a new one, or its owner does
   that from a second radio. There is no extra password for this.

---

## Details

### Packets

A question is MeshCore's request packet (`PAYLOAD_TYPE_REQ`), encrypted between
the radio of whoever asks and the board. Apps send it with `CMD_SEND_BINARY_REQ`
(50) and get the answer as `PUSH_CODE_BINARY_RESPONSE` (0x8C). There is one
answer for each question, matched by its tag, so the app asks for the next part
when it has the last one.

- The first byte is `0x42`, which MeshCore doesn't use. Other room servers don't
  answer it. That is how an app finds out that this isn't a MeshBBS.
- The second byte says what is asked, see below.
- A question has at most 143 bytes with the `0x42`, and an answer 156. More would
  not fit in the frame between the radio and the phone. Radios with a version before
  1.16 take 4 bytes less from the phone, so an app should stay at 139. If the question
  came by flood, the answer also carries the path, and has at most 96.
- An answer starts with the number of the question. 0 instead means "later": this
  radio has used up its airtime, and a `u16` says for how many seconds. 255 means
  that there is nothing to say to this question.
- Packets are filled up with zeros, so everything says how long it is. In a list, a
  length of 0 for a name, or a distance of 0 for a message, is the end.
- Numbers: `u8`, `u16`, `u32` with the lowest byte first. `var` is 7 bits per
  byte, lowest first, and the highest bit means that more follows.

### Questions

| | Question | Answer |
|---|---|---|
| 1 | **Hello**: first room `u8`, what the app can do `u8` (1: the queue, see below) | version `u8`, my level `u8`, my account `u8`, date `u32`, fingerprint of all names `u16`, next room to ask for `u8` or 0, then rooms |
| 2 | **Missing**: room `u8`, how `u8`, up to `var`, ranges | more `u8`, then messages |
| 3 | **Rest**: number `var`, from byte `u8` | length of the whole text `u8`, the text from there on |
| 4 | **Write**: room `u8`, to `u8`, own number `u32`, text | result `u8`, number `var`, date `u32` |
| 5 | **Read**: room `u8`, up to `var` | the same, as the board has it now. What was read doesn't come by itself any more |
| 6 | **Who**: how many `u8`, accounts `u8` each | for each: account `u8`, first 4 bytes of the key, first one on its way `var`, length `u8`, name |

**Rooms** in the answer to Hello: number `u8`, what kind `u8` (add up: 1 private, 2 a
channel, 4 mail, 8 the queue), oldest and newest message `var`, read up to `var`, length `u8`,
name. My level is 2 for members, 3 for admins, 4 for the sysop, plus 16 for users.
Rooms that somebody may not see are left out. If they don't all fit, the app asks
again with the next number.

**"Delivered"** (Luca, 2026-12-30): "first one on its way" in Who is the first private
message from me that this person's radio hasn't confirmed yet, or 0 if there is none.
So all of mine before that number are delivered, and the others are still on the
board. It means that a message arrived on their radio or in their app, not that
somebody has read it. It says nothing about messages from other people. The app only
asks about people for whom something of mine was still on the board.

**Ranges** in Missing: how many `u8`, and for each the gap since the last one and
the length, both `var`. More than ten are not needed: then the app leaves out the
smallest and gets those few again.

**How** in Missing: 1 newest first, 2 "I have nothing, send texts", 4 "only
fingerprints", 8 "these": then a list of fingerprints follows instead of ranges, how
many `u8` and 4 bytes each, 33 at most, and the answer has only those messages.

**Messages**: distance to the number before `var` (for the first one, the number
itself), author `u8`, for private ones to whom `u8`, seconds since the one before
`var`, length `u8`, text. The seconds may be negative: 0, -1, 1, -2 are sent as 0, 1,
2, 3. Length 0 means that four bytes of fingerprint follow instead of a text. 255
means that it was cut: then come the length of this part and the part, and Rest has
the others.

### Fingerprints

The first 4 bytes of SHA-256 of the date `u32` and the text. For #Public, that is
the date and text as they were sent on the channel, so every radio that heard
them gets the same. About 30 fit into one answer. Taking one message for another
happens about once in 8,000 times that somebody compares a whole week.

What was heard on a channel can contain anything. So before it is stored, and before
an app calculates the fingerprint of what its own radio heard, it is cleaned in the
same way. The text ends at the first zero. A space takes the place of every byte below
32, of 127 and 255, and of each of these characters: U+0080 to U+009F, U+061C, U+200E,
U+200F, U+2028 to U+202E and U+2066 to U+2069. Then it is cut after 160 bytes.

### #Public day by day

There is no log until an admin writes `set public.log on` on the board's admin page.
Then the board has a room called #Public, which is only for reading. Nobody gets those
messages without asking. Their author is 254, because the name is in the text, and the
date is what the sender's radio said. At most 100 messages an hour are written down.

#Public is the same channel everywhere, but the log is for the people around the board
(Luca, 2026-12-30). So only messages for a region that its repeater passes on are written
down, and those without a region if they came over 3 repeaters at most.

Luca's idea of 2026-12-30: ask about each day once. A day that is over doesn't
change any more. As soon as the app has all of it, it never asks about that day
again, so normally it only asks about today.

1. **Which days differ?** The app asks about all days that aren't settled yet, in
   one question. The board answers with 5 or 6 bytes for each: how many messages,
   and a check of 4 bytes. If both are the same in the app, the day is settled.
2. **What is missing?** Only for days that differ, the newest first, the app asks
   for a sketch: 152 bytes, whatever the number of messages. Combined with its
   own, it gives exactly the fingerprints that differ, up to 38 of them.
3. **The texts** of those the app doesn't know. Then this day is settled too, also
   if the app has messages that the board never heard.

The sketch is what Bitcoin's developers use for the same problem:
[Minisketch](https://github.com/bitcoin-core/minisketch) (MIT license). The check
in step 1 is all fingerprints of the day XORed, which is also how a sketch starts.
So if just one message is missing, the check already says which, and step 2 isn't
needed.

| A week of #Public, 700 messages | List of fingerprints | Day by day |
|---|---|---|
| Nothing missing | 19 answers, 30 seconds | 1 short answer, under 1 second |
| 30 missing, on two of the days | 19 answers, 30 seconds | 3 answers, 4 seconds |
| The next time | the same again | only today |

(Calculated for direct reach, without questions and texts.)

- **Days** go from midnight to midnight UTC, by the date inside the message, so
  both sides mean the same ones. A day can be settled from one hour after it
  ended. If somebody with a wrong clock adds something to it later, that is
  missed.
- **A new phone,** or one that was off for a day, sees from the number of messages
  that nearly all of them are missing, and asks for all of that day instead.
- **More than 38 differences:** nothing comes out of the sketch. The app asks for
  each half of the day.
- The board only makes sketches: 39 multiplications for each message, which
  should take 10 to 20 ms for 100 messages on the P1 Pro. To be measured. The
  difficult half is on the phone, with their library.
- Nobody can have a fingerprint of 0: that counts as 1.
- Private messages and rooms don't need this. They have numbers, and ranges of
  numbers are shorter still.

This adds two questions, which only work for logs:

| | Question | Answer |
|---|---|---|
| 7 | **Days**: room `u8`, first day `u16`, which of the 16 from there `u16` | which of them follow `u16`, then for each: how many messages `var`, check `u32` |
| 8 | **Sketch**: room `u8`, from `u32`, up to but without `u32`, how many numbers `u8` (0 or nothing: as many as fit) | how many messages `var`, then up to 38 times `u32` |

Days are counted from 1970. The lowest bit of "which" is the first day. If they don't
all fit, the app asks for the others again. If the question came by flood, a sketch has
23 numbers, which find up to 23 differences, and never anything between 23 and 38.

The numbers of a sketch are what Minisketch writes with 32 bits (`bits = 32`,
implementation 0): the sums of the 1st, 3rd, 5th... power of all fingerprints, in the
field modulo x^32 + x^7 + x^3 + x^2 + 1, each with the lowest byte first. Checked with the
real library (d44dca4): it finds everything in the board's sketches. To check your own code,
8 numbers for the fingerprints 1, 2, 3, `80000000`, `ffffffff`, `deadbeef` and `12345678`:

```
681766b3e52f2ee3fba06205d8da700f42d6c2c02dead9e873a37ceb51d2ad99
```

**A short sketch is enough** if little is missing. From question 7 the app knows how many
messages the board has more, and asks for 4 numbers more than that. If something comes out
that needs all of them, it may be wrong, so then the app asks for the whole sketch.

**What only the app has,** because the board never heard it, comes out of the sketch too.
The app remembers those and leaves them out the next time. Otherwise that day would never
look the same on both sides.

### Channels that the board remembers

Luca's idea of 2026-12-30: "a hybrid channel, which looks like a regular channel but can
also recover missed msgs (only the missed ones!!)". Whoever writes sends once, on the
channel, like everywhere in MeshCore. Everybody in reach hears it, and so does the board,
which writes it down. An app asks only for what its own radio missed, day by day, as for
#Public.

An admin sets them up on the board's admin page, four at most:

- `set channel boat` makes a private one with a new key, and answers with the link that the
  MeshCore app takes, also as a QR code. Only users of the board see it there, and all of it
  is written down, wherever it comes from. The same again makes a new key, for when somebody
  had to go.
- `set channel #krakow` listens to a hashtag channel, whose key comes from its name. For
  these, the same is written down as for #Public.
- `get channels`, `get channel boat` for the link, and `del channel boat` to stop. What is
  there stays until it is too old: 90 days for a private one, 7 for the others. The room goes
  with the last message.

A busy #Public can't push out what was said on a private one: that counts as a room.

| | Question | Answer |
|---|---|---|
| 9 | **Key**: room `u8` | the channel's key, 16 bytes |
| 10 | **Hand in**: room `u8`, date `u32`, text | result `u8`, as for Write |

- **Key** is for the app, which sets up the channel in its radio by itself. The name is the
  one of the room, only #Public is called "Public" there. Nobody gets the key of a room that
  they can't see.
- **Hand in** is for a message that the board didn't hear. The app of whoever wrote it notices,
  because it comes out of the sketch as one that only the app has. Date and text are exactly
  as sent on the channel, with the name in front, so it is the same message for everybody and
  nobody gets it twice. Only users may do that, and only for the last three days.
  With the name in front, 132 bytes fit into a question that every radio takes. So an app
  should send longer texts as several messages on the channel, each with a later date.
- **The number of a channel can be used again** for another one, after the first one was
  deleted. So before an app takes a new key or hands something in, it checks that the number
  still stands for the same channel: by the key, and if that is another one, by the name from
  Hello.

On a channel, whoever has the key can write any name in front. That is so in all of
MeshCore. In rooms and private messages the board knows who it was.

What an admin deletes from a channel stays deleted, although every app in reach still has it:
the board remembers the last 64 of them (16 on a handheld), writes them down no more, and answers a Hand in with
"not allowed". Then the app doesn't try again.

### Private messages from radio to radio

Luca, 2026-12-30: "send msgs to a specific contact directly and only store them [...] IF there
is no ack from the recipient, and store them already encrypted", "it should JUST WORK".

The app sends a normal MeshCore private message from its radio to the other one. The board is in
a repeater that hears it too, so it can keep the packet, and send exactly the same again later.
It can't open it: only the two radios can. **Nobody has to hand anything to the board.**

A receipt says that the other **radio** has a message. If that radio goes off before its phone
came, the message is gone. So the board keeps it until the **app** says that it has it.

What a board keeps, and when it stops:

| | Kept | Until |
|---|---|---|
| No receipt | yes, and sent again: twice at once, at the first sign of life, then every hour, later every 4 hours | the radio confirms it, or 90 days |
| Receipt, and the other app said 1 in Hello | yes, but not sent again by itself | the app has it, or 30 days |
| Receipt, any other app | no | |

- It only keeps what goes between two people of this board. The keys of their radios may not
  begin with the same byte as anybody else's here, because more isn't readable in the packet.
- It can't check who made a packet, because anybody can put these two bytes in front of rubbish.
  So whatever no app asked for has a small space of its own: 20 from one person to another, 100
  that the other radio confirmed, and 512 for all (on a P1 Pro). If that is full, the oldest of
  the two people with the most makes room. After 200 in an hour only those with less than 5 get
  one, after 400 only
  those with none, and after 600 nobody, so that a flood doesn't wear out the chip. None of it counts for a mailbox. What an app asked for does, and goes out first.
- A receipt is only a number, and nobody but the sender can tell which message it is for. So the
  board only takes it for a message if there is no other one that it could be for: in the last 15
  seconds it heard no other private message from anybody, or the app named the number. If in
  doubt, it sends the message again. That costs one transmission, and nothing gets lost.
- A receipt that comes as a packet with a way (`PATH`) says between whom it is, but it can be made
  up. Whoever is near enough can make the board stop sending. With an app at the other end nothing
  is lost by that, because the message stays until that app has it.
- **Which way:** a radio that gets a message by flood tells the sender the way it came, and the
  sender uses that from then on. So the board never starts a flood in somebody else's name. It
  sends the message directly, if it knows the way to the other radio. Otherwise, and also if that
  didn't work, it goes on the way that the packet came: with the same repeaters in front, and its
  own as the last one, as if the repeater had passed it on just now.
- **If the other radio is there and doesn't confirm,** because it can't open the message or heard it
  already, more signs of life change nothing: a few tries at once, then one an hour, until it was
  silent for 5 minutes. All other messages go first, and those that the app of the recipient asks
  for (8) before all others. That is so the first time. If the app asks for one again, it gets
  another turn, but not before the others. If the radio is gone for days, that is every 4 hours.
- **If the other radio doesn't know the sender,** it can't open the message, and doesn't say so
  either. An app that uses this page adds the sender by itself (Radios). To anybody else the board
  writes once "Bob wants to write to you", and then the link that adds Bob, as a message of its own
  that can be copied. Only for messages that an app asked about, and only after the message itself
  wasn't confirmed, so whoever was just away doesn't get to see it. After a restart of the board it
  can come once more.

**In Hello,** whoever has something in there gets a room with number 200, kind 8 and the name
Queue. Nobody else hears about it.

| | Question | Answer |
|---|---|---|
| 2 | **Missing**: 200 `u8`, 0 `u8`, up to `var` or 0 | more `u8`, then what waits for me and from me, the newest first |
| 2 | **Missing**: 200 `u8`, 8 `u8`, 0 `u8`, how many `u8`, numbers `u32` each | 0 `u8`. The board sends these to my radio again |
| 10 | **Hand in**: 200 `u8`, to whom `u8`, seconds since the first try `u16`, seconds since the last try `u16`, how many tries that were `u8`, length of the packet `u8`, how many receipts `u8` (1 to 4), receipts `u32` each | result `u8`: 0 the board has it, 7 send it again, 5 the chip can't be read or written just now: ask once more. 2 and 4 as for Write |
| 11 | **Have**: how many `u8`, numbers `var` each | for how many of them that changed something `u8`. If that is less than it should be, ask for the queue |
| 13 | **Radios**: account `u8` | how many `u8`, and their keys, 32 bytes each. The one whose app asked the board last comes first. As many as fit: 4, or 2 if the question came by flood |
| 14 | **Seen**: how many `u8`, numbers `var` each | the same as for Have |

**What waits:** distance to the number before `var` (for the first one, the number itself), author
`u8`, to whom `u8`, state `u8`, seconds since the one before `var` as in messages, length of the
packet `u8`, receipt `u32`. The date is when the board heard it. The state is a sum of these:

| | |
|---|---|
| 1 | the other radio has confirmed it |
| 2 | the app of the sender has asked about it |
| 4 | the other **app** has it. Only the sender sees that, and the packet is gone |
| 8 | the other app wants it again |

- **4:** the app of the sender must not guess that a message arrived because it isn't in the queue
  any more: it could also have made room for another one, or the board never heard it. So if the
  sender has an app that said 1 in Hello, a small entry stays when the recipient says Have. It
  keeps its number. There can be more than one for a message, if several tries were there. The sender's app
  answers with Seen, and it goes. Otherwise it goes after 30 days, or the oldest first if there are
  more than 128 on the board (32 on a handheld). It doesn't count for a mailbox.
- **8:** radios ignore a packet that is among the last 160 they heard, also if they couldn't open
  it. That is so for the first message from somebody who isn't among the contacts yet. The board
  can only send the same packet, so the app of the sender has to send a new try, see below. It is
  set when the app of the recipient asks for that number, and goes when the radio confirms it.

**The receipt** in there is the one that the board heard, or the first one from Hand in. 0 means that
it knows neither. That happens even if the radio confirmed the message, because a receipt that comes
with a way (`PATH`) is locked.

**One message, several entries:** the board can't know which packets are tries of one message.
Those of a message of up to 11 letters look all different, so it keeps each of them. Of a longer one
only the first 16 bytes are different, but that is also so for "Come at 5pm tomorrow" and "Come at
6pm tomorrow". So it keeps the first and the latest one of those. After Hand in all of them have the
same receipt, so an app shows them as one. Once one of them is confirmed, the board deletes the others. It takes
those from the time and with the length that the app names, the first ones first, 8 at most.

**The length of the packet:** 4 + 16 × ⌈(5 + n) / 16⌉ for n bytes of text, and from try 4 on, where
MeshCore adds two bytes, 4 + 16 × ⌈(7 + n) / 16⌉. MeshCore allows 160 bytes, but only 158 from try 4 on,
and radios with an older version cut a text after 156 when they give it to their phone. **So an app
should allow 156.**

**0 is no promise.** It means that the board has something that fits, and nobody but the two
radios can check a packet. So it never means "Anna has it", and the app still sends it again
now and then, see below. If more fits than the app says it has sent, the board keeps it all, but
answers 7: some of it is from somebody else, and maybe the real one isn't there. It stays 7 until the
board has heard one more, however often the app asks.

**Have** from the one who got it: my phone has it, delete it. From the one who sent it: my radio
got a receipt, so stop sending it. The board can miss a receipt that comes another way.

**Seen** from the one who sent it: I know that the other app has it (state 4). Have does nothing for
those, because a receipt can arrive late, and the app must not miss the 4 because of that.

**The number of a receipt** is what a radio gives the app when it sends (`expected_ack`, in
`RESP_CODE_SENT`). The app of the recipient calculates it: the first 4 bytes of SHA-256 of the
date `u32`, the number of the try modulo 4 `u8`, the text, and the key of the sender.

What an app does:

1. **Send** as usual, with a few tries. All of them have the same date and text, and the number of
   the try is different, so each has a receipt of its own. Any of them will do: "On Anna's radio".
2. **No receipt:** ask with Hand in, before the next message to the same person, once for each
   round of tries: 0 to 3, or a single late one. The time of the last try matters: "OK" and "yes"
   are equally long, and the board has to know that the second one isn't the first. Always name the receipts of all four numbers,
   in the same order, because the board knows the message by the first one. The app can
   calculate those it hasn't sent yet. 0 means "Waiting
   for Anna". For 7, send it once more by flood and ask again, but only once: after a second
   7 the next try is due hours later, as below. If a receipt comes later, tell the board with
   Have.
3. **When it syncs,** ask for the queue if Hello lists it. If it is long and the board says "later",
   go on afterwards where that was, not from the top, or the end never comes. Whatever is in there for me and in the
   phone too goes into Have. Everything else for me: ask for it with 8, also if no radio has
   confirmed it. It comes from the radio like any message. If the sender isn't among the contacts,
   add them first (Radios). Each question makes the board send, so at most once an hour for the
   same message.
4. **What I sent:** state 4 means delivered, then answer with Seen. State 1 means that it's on the
   other radio. If an entry disappears without 4, that says nothing, and the app leaves the message
   as it was. The same goes for a 4 with receipt 0, because time and length don't say for sure
   which message it was. **State 1 with receipt 0:** tell the board the numbers with Hand in, within
   an hour. The other app can't recognize the message without them, see 6. If it's too late for
   that, and no 4 comes, send the message once more as in 5, a few times at most.
5. **State 8** on something that I sent: send it once more as a new packet, with the same date and
   text and the next number of the try, from 4 on. At most once an hour because of that. **The app
   has to remember the 8 until the message really went out again,** also if the board doesn't show
   it any more: a receipt for the old packet clears it there. A radio that is full can confirm a
   message without keeping it for the phone, and then only the new try gets it there.
6. **Sort** by the date inside the message, and never show the same sender, date and text twice.
   **Only the receipt says that a message is here.** Never say Have because sender, time and length
   fit: "OK" and "yes" are equally long. The board would delete one that never came, and the sender
   would read "delivered". In the simulation of the app that happened in 1 of about 250 runs, and
   narrower times only made it rarer. The receipt can also be the one of **another message**: it doesn't say whose it is,
   and if the board missed the packet it belongs to, it takes it for the one it heard. So check the
   length too, and if it doesn't fit, treat the receipt as 0.
   **With receipt 0 never say Have, only ask for it,** and not for ever: a radio ignores a packet that
   it heard already, and each time costs airtime. Three times at most, and only once, after 6 hours,
   if something from the same sender with that length came within 2 minutes of it. In that case look
   at the queue after 20 minutes, without asking for the message: by then the app of the sender has
   usually named the receipt, and "delivered" doesn't take 6 hours.
7. **Leave 20 seconds between messages that go out again by themselves.** If there are two within 15
   seconds, the board can't tell which of them a receipt is for.
8. The other radio needs mine as a contact, and the other way round: Radios has the keys. A
   message is locked for one radio, so send to the one that was used last.

**A new try when it waits for long.** Radios and repeaters ignore a packet that is among the last
160 they heard. The board can only send the same one again, so if there is another repeater in
between, or a radio that stayed on has lost the message, it may never get through (in the
simulation not within 12 hours, because nobody else was talking). So the app of the sender
sends it once more by flood when it has been waiting for some hours, at most every 6 hours:
same date, same text, and a higher number of the try, from 4 on. That is a new packet for
everybody, and still the same message for the other app. If there is no receipt again, ask with
Hand in, as above. The board keeps the new try with the others, 8 at most for one message.

### Leaving, and telling those in charge

| | Question | Answer |
|---|---|---|
| 12 | **Leave**: the date from Hello `u32`, the name of my account, text | result `u8`, as for Write |

This deletes the account with all its radios, its mail, and everything it posted in rooms (Luca,
2026-12-30). If the name isn't right, nothing happens (3), nor if the board said that date more
than an hour ago (6): then it could be a recording. The board overwrites the texts, a few at a
time, also across a restart, and the name and key the next time it tidies the chip.

What stays: private messages that others got, which are theirs, and what was said on channels,
because the board can't know who that was. It goes after 7 or 90 days. Afterwards the board
doesn't know this radio any more, so no answer at all can also mean that it worked.

**Reports:** a private message (Write, room 1) to account 255 goes to each admin and the sysop,
so an app doesn't have to know who they are. The limits for private messages count here too.

### When does the board send a fingerprint instead of a text?

- In a log of a channel: when the app asks for it.
- Elsewhere: if this radio already confirmed the message. After "I have nothing"
  never.

### Writing

The app makes up a number for each message and repeats the question until there is
an answer. The board remembers the last 32 of all apps with their results, also when it has tidied
the chip, so a repeated one gets the same answer and isn't posted twice. The app's number is on the chip before the
message is, so that also holds after a restart, and the same words with another number are
another message. (Until 2026-12-31, version 3, the board compared the words after a restart
instead, and could take a second "ok" within ten minutes for the first one.)

Results: 0 kept, 1 too fast, 2 mailbox full, 3 not allowed, 4 no such room or
person, 5 the flash chip doesn't work, 6 older than the last one from this radio (a
recording, or its clock was set back). For Hand in also 7, see the queue.

### When something gets interrupted

An app is closed, or the radio is out of reach, at any time. What it has by then must not be lost:

- **Channels, the first time:** by number, the newest first. Go on like that until the known numbers
  reach down to 1, also the next time. Day by day with hundreds missing is a lot of sketches.
- **Day by day:** fetch as soon as there is enough for one question, not everything at the end.

### Several radios, one account

An app sends these as normal messages, so they also work without one. They aren't in
the list of commands, but `H LINK` explains them.

- `LINK` on a radio with an account answers with a code of six digits, good for ten
  minutes and one use. Three wrong tries end it. If there are several radios, the
  answer also lists them, with the first 4 bytes of their keys.
- `LINK anna 482177` on the other radio adds it to that account. Users can have eight
  radios, and guests two. The others hear that there is one more.
- `UNLINK` ends it for the radio that says so, and `UNLINK 2` for number 2 on the list.
  If that was the first one, the next one takes its place: name, messages and rights
  stay the same, and only the key that people see changes.
- **The only radio is lost:** `LINK anna` by the sysop gives a code for that account.
  Then `UNLINK 1` on the new radio ends it for the lost one.
- Whatever somebody writes comes from the account, and doesn't go to their own other
  radios by itself. An app gets it with Missing.
- What was read counts for the account. What was delivered counts for each radio, and
  for the sender one of them is enough.
- Level and rights are the same on all of them, also if somebody is banned. Only the
  sysop's rights need the password on each radio.

### What the board stores

Each message once, as today. New: how far each account has read, which accounts
belong together, and which room is a log. All of these are added to the end of the
log, like everything else, and older versions skip them.

Private messages, rooms (with private channels) and the other logs each get a share of what fits on the chip after
tidying: about 40%, 40% and 20%.

- **Private messages** are never dropped to make room. The sender hears "mailbox full"
  at 800 for the other person, at 2,500 on the whole board, or when their share is
  used up. At most 50 can be from one guest, and half of all
  from anybody else, so that nobody can fill all mailboxes alone.
  Whoever has 770 or more is told so when they read their mail.
- **Posts** go when they are older than 90 days, or the oldest ones when their share is
  used up. That happens when the chip is tidied, so they may stay longer. The list in
  memory holds about 4,000 messages, so at least 1,500 posts. If there are more, the
  oldest posts go first.
- **If the clock may have been wrong,** nothing goes because of its age: when there are
  more than 30 days between two messages, those before that stay.

### Limits

- Whoever may not see a room or channel gets the same answer to every question about it as if
  it didn't exist.
- Answers count towards the 1% of airtime. When it is used up, the answer is
  "later" with the number of seconds. It says so once, and then nothing until that time.
  After that there is airtime for about one answer, so the app goes on with the same question.
  If it began with Hello again, it would never get any further.
- Twenty questions a minute for each radio. After that there is no answer until the next
  minute, so the app has to count them itself.
- Only accounts get answers. Strangers and those still waiting get none.

### Before there is an app

1. The board and the protocol, with a simulation that loses 30% of all packets and
   restarts the board in between. Afterwards the app has to have everything, once.
2. The same with random questions, as for everything else that comes from the air.
3. A small program on the Mac that uses the dongle, for real radios: `tools/sync.py`. It
   is also an example of the app's side. `tools/sync_test.py` tries it with the real
   board, but without a radio.
