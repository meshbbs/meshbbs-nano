#!/usr/bin/env python3
"""Asks a board for messages the way an app does: see docs/SYNC.md.

Through any radio with MeshCore's companion firmware that the board knows as a member:

    python sync.py --radio 192.168.1.20:5000 --board 43f917c8 rooms
    python sync.py --radio /dev/cu.usbmodem101 --board 43f917c8 get
    python sync.py --radio ... --board ... log
    python sync.py --radio ... --board ... write 3 "Hello from the Mac"
    python sync.py --radio ... --board ... mail Anna "Only for Anna"
    python sync.py --radio ... --board ... join boat
    python sync.py --radio ... --board ... say boat "On the channel, for everybody who has it"

What it has is kept in a file, so the next time it only asks for the rest. Needs the
Python package "meshcore", but not for the class App, which works with any way to ask.
"""
import argparse, asyncio, hashlib, json, os, random, re, struct, sys, time

HELLO, MISSING, REST, WRITE, READ, WHO, DAYS, SKETCH, KEY, HAND_IN, HAVE, LEAVE, RADIOS, SEEN = range(1, 15)
LATER, NO = 0, 255
NEWEST, TEXTS, PRINTS, PICK = 1, 2, 4, 8
PRIVATE, LOG, LETTERS, WAITING = 1, 2, 4, 8
QUEUE = 200
ON_RADIO, ASKED_FOR, GOT_IT, WANTS_IT = 1, 2, 4, 8
RESULTS = ["kept", "too fast", "mailbox full", "not allowed", "no such room or person", "the chip doesn't work", "too old", "send it again"]
MOST = 143
A_MINUTE = 20
DIFFERENCES = 38
DAY = 86400


# What was heard on a channel

def clean(text):
    """The same as the board does before it stores what it heard."""
    text = text.split(b"\0")[0]
    tricky = rb"\xc2[\x80-\x9f]|\xd8\x9c|\xe2\x80[\x8e\x8f\xa8-\xae]|\xe2\x81[\xa6-\xa9]|[\x00-\x1f\x7f\xff]"
    return re.sub(tricky, b" ", text)[:160]


def fingerprint(date, text):
    return struct.unpack("<I", hashlib.sha256(struct.pack("<I", date) + text).digest()[:4])[0] or 1


# Sketches: numbers with 32 bits, as in Bitcoin's Minisketch

def times(a, b):
    r = 0
    while b:
        if b & 1:
            r ^= a
        b >>= 1
        a <<= 1
        if a >> 32:
            a ^= 0x1_0000_008D
    return r


def inverse(a):
    r, p = 1, a
    for _ in range(31):
        p = times(p, p)
        r = times(r, p)
    return r


def sketch(prints, size):
    sums = [0] * size
    for p in prints:
        square = times(p, p)
        for i in range(size):
            sums[i] ^= p
            p = times(p, square)
    return sums


def divide(a, b):
    """The rest of one polynomial by another whose highest number is 1. Lowest first."""
    a = a[:]
    while len(a) >= len(b):
        k = a.pop()
        if k:
            at = len(a) + 1 - len(b)
            for i in range(len(b) - 1):
                a[at + i] ^= times(k, b[i])
    while a and a[-1] == 0:
        a.pop()
    return a


def quotient(a, b):
    a, q = a[:], []
    while len(a) >= len(b):
        k = a.pop()
        q.append(k)
        at = len(a) + 1 - len(b)
        for i in range(len(b) - 1):
            a[at + i] ^= times(k, b[i])
    return q[::-1]


def monic(a):
    k = inverse(a[-1])
    return [times(x, k) for x in a]


def differences(sums):
    """The numbers that make up this sketch, or None if there are too many."""
    if not any(sums):
        return []
    s = [0]
    for i in range(1, 2 * len(sums) + 1):
        s.append(sums[i // 2] if i % 2 else times(s[i // 2], s[i // 2]))
    s = s[1:]
    # Berlekamp and Massey: the shortest rule that all sums follow
    c, b, l, m, last = [1], [1], 0, 1, 1
    for n in range(len(s)):
        d = 0
        for i in range(min(l, len(c) - 1) + 1):
            d ^= times(c[i], s[n - i])
        if d == 0:
            m += 1
            continue
        old, k = c, times(d, inverse(last))
        c = c + [0] * (len(b) + m - len(c))
        for i, x in enumerate(b):
            c[i + m] ^= times(k, x)
        if 2 * l <= n:
            l, b, last, m = n + 1 - l, old, d, 1
        else:
            m += 1
    while c[-1] == 0:
        c.pop()
    if l > len(sums) or len(c) != l + 1:
        return None
    # The numbers are the roots of this one, the other way round
    f = c[::-1]
    powers, x = [], divide([0, 1], f)
    for _ in range(32):
        powers.append(x)
        square = [0] * (2 * len(x) - 1) if x else []
        for i, v in enumerate(x):
            square[2 * i] = times(v, v)
        x = divide(square, f)
    if x != powers[0]:
        return None   # not all of them are different
    found, todo = [], [f]
    while todo:
        f = todo.pop()
        if len(f) == 2:
            found.append(f[0])
            continue
        # A random half of the roots, by their trace
        k, t = random.getrandbits(32) or 1, []
        for p in powers:
            t += [0] * (len(p) - len(t))
            for i, v in enumerate(p):
                t[i] ^= times(k, v)
            k = times(k, k)
        a, b = f, divide(t, f)
        while b:
            b = monic(b)
            a, b = b, divide(a, b)
        todo += [f] if len(a) in (1, len(f)) else [a, quotient(f, a)]
    return found


# Questions and answers

def var(v):
    out = bytearray()
    while v > 0x7F:
        out.append(v & 0x7F | 0x80)
        v >>= 7
    return bytes(out) + bytes([v])


class Answer:
    def __init__(self, data):
        self.data, self.at = data, 0

    def more(self):
        """Packets are filled up with zeros, and nothing in a list is only zeros."""
        return any(self.data[self.at:])

    def bytes(self, n):
        if self.at + n > len(self.data):
            raise ValueError("an answer ends too early")
        self.at += n
        return self.data[self.at - n:self.at]

    def u8(self):
        return self.bytes(1)[0]

    def u16(self):
        return struct.unpack("<H", self.bytes(2))[0]

    def u32(self):
        return struct.unpack("<I", self.bytes(4))[0]

    def var(self):
        v = at = 0
        while True:
            b = self.u8()
            v |= (b & 0x7F) << at
            at += 7
            if b < 0x80:
                return v

    def signed(self):
        v = self.var()
        return v >> 1 ^ -(v & 1)


class Refused(Exception):
    pass


class App:
    """`ask` sends one question and returns the answer, or None if nothing came."""

    def __init__(self, ask, have=None, sleep=asyncio.sleep, now=time.time, queue=False):
        self.ask, self.sleep, self.now = ask, sleep, now
        # Whether this app says which private messages it has: see have_these
        self.queue = queue
        # Files from before there was more than one channel start again
        have = have if have and "logs" in have else {}
        # By number: room, from, to, date, text. For each channel by fingerprint: date, text
        self.messages = {int(i): tuple(m) for i, m in have.get("messages", {}).items()}
        self.logs = {int(r): {int(i): tuple(m) for i, m in log.items()} for r, log in have.get("logs", {}).items()}
        # What the board doesn't have, and which of it was written here
        self.extra = {int(r): set(all) for r, all in have.get("extra", {}).items()}
        self.mine = {int(r): set(all) for r, all in have.get("mine", {}).items()}
        # For each room the numbers it needn't ask for again, and days that are complete
        self.complete = {int(r): [tuple(x) for x in all] for r, all in have.get("complete", {}).items()}
        self.settled = {int(r): set(all) for r, all in have.get("settled", {}).items()}
        self.people = {int(i): p for i, p in have.get("people", {}).items()}
        self.names = have.get("names")
        self.rooms, self.me, self.level = {}, None, None
        self.asked = self.lost = self.received = 0
        self.lately = []
        self.tries = 12

    def have(self):
        lists = {k: {r: sorted(all) for r, all in getattr(self, k).items()} for k in ("settled", "extra", "mine")}
        return {"messages": self.messages, "logs": self.logs, "complete": self.complete, "people": self.people, "names": self.names, **lists}

    async def question(self, kind, rest=b""):
        q = bytes([kind]) + rest
        assert len(q) < MOST
        tries = 0
        while tries < self.tries:
            # Whoever asks more often gets no answer
            self.lately = [t for t in self.lately if self.now() - t < 61]
            if len(self.lately) >= A_MINUTE:
                await self.sleep(61 - (self.now() - self.lately[0]))
                continue
            self.lately.append(self.now())
            self.asked += 1
            data = await self.ask(q)
            if not data:
                tries += 1
                self.lost += 1
                continue
            self.received += len(data)
            a = Answer(data)
            first = a.u8()
            if first == LATER:
                await self.sleep(a.u16() + 1)
            elif first == NO:
                raise Refused(f"the board has nothing to say to question {kind}")
            elif first == kind:
                return a
        raise Refused("no answer. Is this a MeshBBS, and does it know this radio?")

    async def hello(self):
        rooms, first = {}, 0
        while True:
            a = await self.question(HELLO, bytes([first, self.queue]))
            if a.u8() != 1:
                raise Refused("this board speaks a newer language")
            self.level, self.me, self.date, names, first = a.u8(), a.u8(), a.u32(), a.u16(), a.u8()
            while a.more():
                room, kind, oldest, newest, read = a.u8(), a.u8(), a.var(), a.var(), a.var()
                name = a.bytes(a.u8()).decode(errors="replace")
                rooms[room] = {"name": name, "kind": kind, "oldest": oldest, "newest": newest, "read": read}
            if first == 0:
                break
        self.rooms = rooms
        if names != self.names:
            self.people, self.names = {}, names
        return rooms

    def settle(self, room, first, last):
        joined = []
        for a, b in sorted(self.complete.get(room, []) + [(first, last)]):
            if joined and a <= joined[-1][1] + 1:
                joined[-1] = (joined[-1][0], max(joined[-1][1], b))
            else:
                joined.append((a, b))
        self.complete[room] = joined

    def messages_in(self, a, letters):
        """Those in an answer to Missing: number, from, to, date, text or None, fingerprint."""
        number = date = 0
        while a.more():
            step = a.var()
            number = number - step if number else step
            author, to = a.u8(), a.u8() if letters else 255
            date = (date + a.signed()) & 0xFFFFFFFF
            n, cut, text, known = a.u8(), False, None, None
            if n == 0:
                known = a.u32()
            else:
                cut = n == 255
                text = a.bytes(a.u8() if cut else n)
            yield number, author, to, date, text, cut, known

    async def rest(self, number, text=b""):
        while True:
            a = await self.question(REST, var(number) + bytes([len(text)]))
            whole = a.u8()
            text += a.bytes(min(whole - len(text), len(a.data) - a.at))
            if len(text) >= whole:
                return text

    async def fetch(self, room, most=None):
        """Everything in a room that isn't here yet, the newest first."""
        kind, newest = self.rooms[room]["kind"], self.rooms[room]["newest"]
        how, count = NEWEST | (0 if room in self.complete else TEXTS), 0
        while newest and (most is None or count < most):
            had = sorted(sorted(self.complete.get(room, []), key=lambda r: r[0] - r[1])[:10])
            if had and had[0][0] == 1 and had[0][1] >= newest:
                break
            q, at = bytes([room, how]) + var(newest) + bytes([len(had)]), 0
            for a, b in had:
                q += var(a - at) + var(b + 1 - a)
                at = b + 1
            a = await self.question(MISSING, q)
            more, lowest = a.u8(), newest
            for number, author, to, date, text, cut, _ in self.messages_in(a, kind & LETTERS):
                if text is None or cut:
                    text = await self.rest(number, text or b"")
                if kind & LOG:
                    self.heard(room, date, text)
                else:
                    self.messages[number] = (room, author, to, date, text.decode(errors="replace"))
                lowest, count = number, count + 1
            self.settle(room, lowest if more else 1, newest)
            if not more:
                break
        return count

    def heard(self, room, date, text, mine=False):
        """What this radio heard on the channel itself, or sent there."""
        text = clean(text)
        if text.strip():
            p = fingerprint(date, text)
            self.logs.setdefault(room, {})[p] = (date, text.decode(errors="surrogateescape"))
            if mine:
                self.mine.setdefault(room, set()).add(p)

    def shared(self, room, start, end):
        """Fingerprints from this time, without those that the board doesn't have anyway."""
        extra = self.extra.get(room, set())
        return [p for p, (date, _) in self.logs.get(room, {}).items() if start <= date < end and p not in extra]

    async def fetch_log(self, room, days=None):
        """Only what this radio didn't hear, one day after the other."""
        # The first time by number, also if that was interrupted: then it isn't complete down to 1
        ranges = self.complete.get(room)
        if not self.logs.get(room) or (ranges and min(ranges)[0] > 1):
            return await self.fetch(room)
        # So long the board keeps them
        days = days or (90 if self.rooms.get(room, {}).get("kind", 0) & PRIVATE else 7)
        today = int(self.now()) // DAY
        settled = self.settled.setdefault(room, set())
        todo = {d for d in range(today - days, today + 1) if d not in settled}
        checks = {}
        while todo:
            first = min(todo)
            which = sum(1 << d - first for d in todo if d - first < 16)
            a = await self.question(DAYS, struct.pack("<BHH", room, first, which))
            done = a.u16()
            for i in range(16):
                if done >> i & 1:
                    checks[first + i] = (a.var(), a.u32())
                    todo.discard(first + i)
            if not done:
                raise Refused("no day in the answer")
        wanted, got = [], 0
        for day, (count, check) in sorted(checks.items(), reverse=True):
            def differs():
                own, whole = self.shared(room, day * DAY, (day + 1) * DAY), check
                for p in own:
                    whole ^= p
                return count - len(own), whole
            more, whole = differs()
            if more == 1:
                # Then this is its fingerprint, unless there are also differences the other way
                got += await self.pick(room, [whole])
                more, whole = differs()
            if (more, whole) != (0, 0):
                wanted += await self.compare(room, day * DAY, (day + 1) * DAY, more)
            # At once, or an interruption would cost all that was compared
            if len(wanted) >= 33:
                got += await self.pick(room, wanted)
                wanted = []
        got += await self.pick(room, wanted)
        for day in checks:
            if (day + 1) * DAY + 3600 < self.now():
                settled.add(day)
        return got

    async def compare(self, room, start, end, more=DIFFERENCES):
        """Fingerprints of what only the board has from this time. `more` is how many messages
        it has more, or fewer: with little to find, a short sketch is enough."""
        own, log, extra = self.shared(room, start, end), self.logs.setdefault(room, {}), self.extra.setdefault(room, set())
        size = min(abs(more) + 4, DIFFERENCES)
        a = await self.question(SKETCH, struct.pack("<BIIB", room, start, end, size))
        count = a.var()
        # By flood there is less space, and zeros at the end don't count
        size = min(size, DIFFERENCES if len(a.data) - a.at >= DIFFERENCES * 4 else 23)
        sums = [a.u32() for _ in range(size)]
        found = differences([x ^ y for x, y in zip(sums, sketch(own, size))])
        # A short one can come out by chance, but hardly ever with a number to spare
        if found is not None and len(found) >= abs(count - len(own)) and (len(found) < size or size >= 20):
            wanted = [p for p in found if p not in log]
            extra ^= set(found) - set(wanted)
            return wanted
        if size < 20:
            return await self.compare(room, start, end)
        if end - start < 2:
            raise Refused("too many messages in one second")
        middle = (start + end) // 2
        return await self.compare(room, middle, end) + await self.compare(room, start, middle)

    async def pick(self, room, wanted):
        wanted, got = list(dict.fromkeys(wanted)), 0
        while wanted:
            some = wanted[:33]
            a = await self.question(MISSING, bytes([room, NEWEST | PICK, 0, len(some)]) + b"".join(struct.pack("<I", p) for p in some))
            a.u8()
            before = len(wanted)
            for number, _, _, date, text, cut, _ in self.messages_in(a, False):
                if cut:
                    text = await self.rest(number, text)
                p = fingerprint(date, text)
                if p in wanted:
                    wanted.remove(p)
                    self.heard(room, date, text)
                    got += 1
            if len(wanted) == before:
                wanted = wanted[33:]   # gone in the meantime
        return got

    async def get(self):
        """All that is new, private messages first."""
        rooms = await self.hello()
        count = 0
        for room in sorted((r for r in rooms if r != QUEUE), key=lambda r: (not rooms[r]["kind"] & LETTERS, not rooms[r]["kind"] & PRIVATE)):
            count += await (self.fetch_log if rooms[room]["kind"] & LOG else self.fetch)(room)
            if rooms[room]["kind"] & LOG:
                await self.hand_in(room)
        return count

    async def key(self, room):
        """The key of a channel, to set it up in the radio."""
        return (await self.question(KEY, bytes([room]))).bytes(16)

    async def hand_in(self, room):
        """What was written here and the board didn't hear. Only right after fetch_log."""
        results = []
        for p in self.mine.get(room, set()) & self.extra.get(room, set()):
            date, text = self.logs[room][p]
            a = await self.question(HAND_IN, struct.pack("<BI", room, date) + text.encode(errors="surrogateescape"))
            result = a.u8()
            results.append(RESULTS[result] if result < len(RESULTS) else f"error {result}")
            if result == 0:
                self.extra[room].discard(p)
            elif RESULTS[result] in ("not allowed", "too old"):
                self.mine[room].discard(p)   # an admin deleted it, so don't ask again
        return results

    async def who(self, accounts):
        """Names, and for each the first message from here that is still on its way."""
        todo, first = sorted(set(accounts)), {}
        while todo:
            a = await self.question(WHO, bytes([len(todo[:100])]) + bytes(todo[:100]))
            last = -1
            while a.more():
                account, key, way = a.u8(), a.bytes(4), a.var()
                name = a.bytes(a.u8()).decode(errors="replace")
                self.people[account] = {"name": name, "key": key.hex()}
                first[account] = way
                last = account
            asked = todo[:100]
            todo = todo[100:] if last < 0 else [t for t in todo if t > last]
            if last >= 0 and asked[-1] == last:
                todo = [t for t in todo if t not in asked]
        return first

    # Private messages from radio to radio, of which the board only has the locked packet

    async def waiting(self):
        """What the board keeps for me or from me: number, from, to, state, time, receipt, and how
        long the packet is. Only the receipt says which message it is. If that is 0, sender, time
        and length say which one it could be: enough to ask for it, but not for have_these."""
        found, to = [], 0
        while True:
            a = await self.question(MISSING, bytes([QUEUE, 0]) + var(to))
            more = a.u8()
            number = date = 0
            while a.more():
                step = a.var()
                number = number - step if number else step
                author, reader, state = a.u8(), a.u8(), a.u8()
                date = (date + a.signed()) & 0xFFFFFFFF
                length = a.u8()
                found.append((number, author, reader, state, date, a.u32(), length))
            if not more:
                return found
            to = number - 1

    async def have_these(self, numbers, what=HAVE):
        """The phone has them, so the board can delete them. Or those that I sent, once my radio
        has a receipt: then the board needn't send them any more."""
        numbers, done = list(numbers), 0
        while numbers:
            some, numbers = numbers[:25], numbers[25:]
            done += (await self.question(what, bytes([len(some)]) + b"".join(var(n) for n in some))).u8()
        return done

    async def seen_these(self, numbers):
        """I know now that the other app has those with GOT_IT, so the board can forget them."""
        return await self.have_these(numbers, SEEN)

    async def send_again(self, numbers):
        """My phone doesn't have these. They come as usual, from the radio. If that ignores them
        because it heard them before, the sender's app sees WANTS_IT and sends a new try."""
        numbers = list(numbers)
        while numbers:
            some, numbers = numbers[:34], numbers[34:]
            await self.question(MISSING, bytes([QUEUE, PICK, 0, len(some)]) + b"".join(struct.pack("<I", n) for n in some))

    async def was_heard(self, to, first, last, tries, text, receipts, late=False):
        """There was no receipt for a message to this account. The first and the last of these
        tries were so many seconds ago, and any of these receipts would have done. Tries after
        the fourth are two bytes longer."""
        length = 4 + (5 + len(text.encode()) + 2 * late + 15) // 16 * 16
        a = await self.question(HAND_IN, struct.pack("<BBHHBBB", QUEUE, to, first, last, tries, length, len(receipts)) + b"".join(struct.pack("<I", r) for r in receipts))
        return RESULTS[a.u8()]

    async def radios(self, account):
        """The keys of somebody's radios, the one used last first."""
        a = await self.question(RADIOS, bytes([account]))
        return [a.bytes(32) for _ in range(a.u8())]

    async def leave(self, name):
        """Deletes the account with all its posts and mail. The board doesn't know this radio
        afterwards, so no answer at all can also mean that it worked."""
        await self.hello()
        a = await self.question(LEAVE, struct.pack("<I", self.date) + name.encode())
        return RESULTS[a.u8()]

    async def report(self, number, why):
        """To whoever is in charge of this board."""
        return await self.write(1, f"Report of #{number}: {why}", 255)

    async def write(self, room, text, to=0):
        own = random.getrandbits(32)
        a = await self.question(WRITE, struct.pack("<BBI", room, to, own) + text.encode())
        result, number, date = a.u8(), a.var(), a.u32()
        if result == 0:
            self.messages[number] = (room, self.me, to if self.rooms.get(room, {}).get("kind", 0) & LETTERS else 255, date, text)
            self.settle(room, number, number)
        return RESULTS[result] if result < len(RESULTS) else f"error {result}", number


# With a real radio

async def main():
    p = argparse.ArgumentParser(description="Asks a MeshBBS board for messages the way an app does.")
    p.add_argument("--radio", required=True, help="address:port, or a USB port")
    p.add_argument("--board", required=True, help="the first characters of the board's key")
    p.add_argument("--file", default="messages.json", help="where to keep what it has")
    p.add_argument("--seconds", type=float, default=8, help="how long to wait for an answer")
    p.add_argument("what", choices=["rooms", "get", "log", "write", "mail", "join", "say"])
    p.add_argument("rest", nargs="*")
    o = p.parse_args()
    from meshcore import EventType, MeshCore
    host, _, port = o.radio.rpartition(":")
    mc = await (MeshCore.create_tcp(host, int(port)) if host else MeshCore.create_serial(o.radio))
    if mc is None:
        sys.exit("no connection to the radio")
    await mc.ensure_contacts()
    board = mc.get_contact_by_key_prefix(o.board)
    if not board:
        sys.exit("the radio doesn't know this board")
    answers = asyncio.Queue()
    mc.subscribe(EventType.BINARY_RESPONSE, lambda e: answers.put_nowait(e.payload))

    async def ask(q):
        sent = await mc.commands.send(b"\x32" + bytes.fromhex(board["public_key"]) + b"\x42" + q, [EventType.MSG_SENT, EventType.ERROR])
        if sent.type == EventType.ERROR:
            await asyncio.sleep(2)
            return None
        tag, until = sent.payload["expected_ack"].hex(), time.monotonic() + o.seconds
        while time.monotonic() < until:
            try:
                a = await asyncio.wait_for(answers.get(), until - time.monotonic())
            except asyncio.TimeoutError:
                break
            if a["tag"] == tag:
                return bytes.fromhex(a["data"])
        return None

    have = json.load(open(o.file)) if os.path.exists(o.file) else None
    app, start = App(ask, have), time.monotonic()

    async def slot(name, free=False):
        """Where the radio has the channel with this name, or a place for it."""
        for i in range(8):
            c = await mc.commands.get_channel(i)
            here = c.payload.get("channel_name", "") if c.type == EventType.CHANNEL_INFO else None
            if here == name or (free and here == ""):
                return i

    async def collect(rooms):
        """What the radio heard on these channels since the last time."""
        at = {await slot("Public" if x["name"] == "#Public" else x["name"]): r for r, x in rooms.items() if x["kind"] & LOG}
        while (m := await mc.commands.get_msg()).type not in (EventType.NO_MORE_MSGS, EventType.ERROR):
            if m.type == EventType.CHANNEL_MSG_RECV and m.payload["channel_idx"] in at:
                app.heard(at[m.payload["channel_idx"]], m.payload["sender_timestamp"], m.payload["text"].encode())

    try:
        rooms = await app.hello()
        room = next((r for r, x in rooms.items() if o.rest and x["name"].lower() == o.rest[0].lower()), None)
        if o.what in ("get", "log"):
            await collect(rooms)
        if o.what == "get":
            print(await app.get(), "new")
        elif o.what == "log":
            for r in rooms:
                if rooms[r]["kind"] & LOG:
                    print(rooms[r]["name"], await app.fetch_log(r), "new", *await app.hand_in(r))
        elif o.what in ("join", "say") and room is None:
            print("no such channel")
        elif o.what == "join":
            i = await slot(rooms[room]["name"], free=True)
            done = await mc.commands.set_channel(i, rooms[room]["name"], await app.key(room))
            print("channel", i, done.type)
        elif o.what == "say":
            text, date = " ".join(o.rest[1:]), int(time.time())
            done = await mc.commands.send_chan_msg(await slot(rooms[room]["name"]), text, date)
            if done.type != EventType.ERROR:
                app.heard(room, date, f"{mc.self_info['name']}: {text}".encode(), mine=True)
            print(done.type)
        elif o.what == "write":
            print(*await app.write(int(o.rest[0]), " ".join(o.rest[1:])))
        elif o.what == "mail":
            await app.who(range(100))
            to = [i for i, x in app.people.items() if x["name"].lower() == o.rest[0].lower()]
            letters = [r for r in rooms if rooms[r]["kind"] & LETTERS]
            print(*(await app.write(letters[0], " ".join(o.rest[1:]), to[0]) if to else ["nobody has that name"]))
        await app.who({m[1] for m in app.messages.values()} | {m[2] for m in app.messages.values() if m[2] < 250})
        name = lambda i: app.people.get(i, {}).get("name", f"account {i}")
        for r, x in rooms.items():
            print(f"{r} {x['name']}: {['', 'private', 'channel', 'private channel', 'private messages', '', '', '', 'waiting'][x['kind']]}")
            all = [(d, t) for d, t in app.logs.get(r, {}).values()] if x["kind"] & LOG else \
                  [(d, f"#{i} {name(f)}{' to ' + name(t) if x['kind'] & LETTERS else ''}: {text}") for i, (room, f, t, d, text) in app.messages.items() if room == r]
            for date, text in sorted(all)[-10:]:
                print("  ", time.strftime("%d.%m. %H:%M", time.localtime(date)), text.encode(errors="replace").decode())
    except Refused as e:
        print("Stopped:", e)
    finally:
        json.dump(app.have(), open(o.file, "w"))
        print(f"{app.asked} questions, {app.lost} without an answer, {app.received} bytes, {time.monotonic() - start:.0f} seconds")
        await mc.disconnect()


if __name__ == "__main__":
    asyncio.run(main())
