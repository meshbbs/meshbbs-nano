#!/usr/bin/env python3
"""Tries sync.py with the real board, without a radio: python3 tools/sync_test.py"""
import asyncio, ctypes, os, random, struct, subprocess, sys, tempfile, unittest
from sync import ASKED_FOR, DAY, GOT_IT, HAND_IN, LOG, ON_RADIO, QUEUE, WANTS_IT, App, Refused, clean, differences, fingerprint, sketch, times

HERE = os.path.dirname(os.path.abspath(__file__))
DISK = """
#include <stdint.h>
#include <string.h>
uint8_t disk[2][1 << 20];
uint32_t used[2];
uint32_t bbs_disk_read(uint32_t d, uint32_t at, uint8_t* to, uint32_t len) {
  uint32_t n = at >= used[d] ? 0 : used[d] - at < len ? used[d] - at : len;
  memcpy(to, disk[d] + at, n);
  return n;
}
uint32_t bbs_disk_write(uint32_t d, uint32_t at, const uint8_t* from, uint32_t len) {
  if (at + len > sizeof(disk[d])) return 0;
  memcpy(disk[d] + at, from, len);
  if (at + len > used[d]) used[d] = at + len;
  return len;
}
"""


def build():
    board, out = os.path.join(HERE, "..", "board"), tempfile.mkdtemp()
    subprocess.run(["cargo", "rustc", "-q", "--locked", "--release", "-p", "glue", "--features", "medium", "--crate-type", "staticlib"], cwd=board, check=True)
    with open(out + "/disk.c", "w") as f:
        f.write(DISK)
    lib = os.path.abspath(board + "/target/release/libglue.a")
    # Only what is used here, and whatever that needs
    used = ["bbs_start", "bbs_tick", "bbs_input", "bbs_output", "bbs_ask", "bbs_overheard"]
    under = "_" if sys.platform == "darwin" else ""
    subprocess.run(["cc", "-shared", "-fPIC", "-o", out + "/board.so", out + "/disk.c", *[f"-Wl,-u,{under}{f}" for f in used], lib], check=True)
    return ctypes.CDLL(out + "/board.so")


def record(kind, body):
    r = bytes([0xFF, len(body)]) + kind + body
    c = 0xFFFF
    for x in r:
        c ^= x << 8
        for _ in range(8):
            c = (c << 1 ^ 0x1021 if c & 0x8000 else c << 1) & 0xFFFF
    return r + struct.pack("<H", c)


class Board:
    """Four people: Alice, Bob and Carol are users, Gina is a guest."""
    NOW = 1_800_000_000
    CASA, PUBLIC, BOAT = 2, 3, 4
    KEY = bytes(range(16))

    def __init__(self, lib, records=()):
        self.lib, self.ms, self.date = lib, 0, {}
        log = b""
        for i, name in enumerate([b"Alice", b"Bob", b"Carol", b"Gina"]):
            log += record(b"U", bytes([i, 2]) + bytes([i + 1]) * 32 + name) + record(b"F", bytes([i, int(i < 3)]))
        log += record(b"K", bytes([2, 1])) + record(b"R", b"\2Casa") + record(b"K", bytes([3, 2])) + record(b"R", b"\3#Public")
        # A channel that only users see: 2 is a log, and 4 more says that
        log += record(b"K", bytes([4, 6]) + self.KEY) + record(b"R", b"\4boat")
        for n, (room, by, to, date, text) in enumerate(records, 1):
            log += record(b"P", struct.pack("<IBBBI", n, room, by, to, date) + text)
        ctypes.memmove(ctypes.addressof((ctypes.c_uint8 * len(log)).in_dll(lib, "disk")), log, len(log))
        (ctypes.c_uint32 * 2).in_dll(lib, "used")[0] = len(log)
        lib.bbs_input.restype = lib.bbs_output.restype = ctypes.POINTER(ctypes.c_uint8)
        lib.bbs_ask.argtypes = [ctypes.c_char_p] + [ctypes.c_uint32] * 3 + [ctypes.c_uint64, ctypes.c_uint32]
        lib.bbs_tick.argtypes = [ctypes.c_uint64, ctypes.c_uint32, ctypes.c_uint32]
        self.restart()

    def restart(self):
        self.lib.bbs_start(random.getrandbits(32))
        self.pass_time(1)

    def now(self):
        return self.NOW + self.ms // 1000

    def overhear(self, to, by, packet, receipt=0, what=0):
        """A private message between two radios, as it is on the air."""
        data = struct.pack("<IB", receipt, 0) + bytes([to + 1, by + 1]) + packet
        ctypes.memmove(self.lib.bbs_input(), data, len(data))
        return self.lib.bbs_overheard(len(data), what, ctypes.c_uint64(self.ms), self.now())

    def pass_time(self, seconds):
        for _ in range(int(seconds) or 1):
            self.ms += 1000
            self.lib.bbs_tick(self.ms, self.now(), 1)

    def ask(self, person, q, most=156):
        self.pass_time(2)
        text = q + bytes(-(5 + len(q)) % 16)
        ctypes.memmove(self.lib.bbs_input(), text, len(text))
        self.date[person] = max(self.now(), self.date.get(person, 0) + 1)
        n = self.lib.bbs_ask(bytes([person + 1]) * 32, len(text), self.date[person], most, self.ms, self.now())
        a = bytes(self.lib.bbs_output()[:n])
        return a + bytes(-(4 + n) % 16) if n else None

    def app(self, person, have=None, lose=0.0, most=156, restarts=0.0):
        async def ask(q):
            if random.random() < restarts:
                self.restart()
            if random.random() < lose:
                return self.pass_time(6)
            a = self.ask(person, q, most)
            return self.pass_time(6) if random.random() < lose else a

        async def sleep(seconds):
            self.pass_time(seconds)
        app = App(ask, have, sleep, self.now)
        # Half of all questions fail when three in ten packets do, there and back
        app.tries = 60
        return app


def week(count, seed=1):
    dice = random.Random(seed)
    return [(Board.PUBLIC, 254, 255, Board.NOW - 6 * DAY + i * 6 * DAY // count, f"Zoe: message {i} {'la ' * dice.randrange(20)}".strip().encode()) for i in range(count)]


class Tests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.lib = build()

    def setUp(self):
        random.seed(5)

    def test_the_same_sketch_as_minisketch(self):
        # Made with the real one, d44dca4
        numbers = [1, 2, 3, 0x80000000, 0xFFFFFFFF, 0xDEADBEEF, 0x12345678]
        self.assertEqual(struct.pack("<8I", *sketch(numbers, 8)).hex(), "681766b3e52f2ee3fba06205d8da700f" "42d6c2c02dead9e873a37ceb51d2ad99")

    def test_sketches(self):
        self.assertEqual(times(0x80000000, 2), 0x8D)
        for n in (0, 1, 2, 7, 22, 23, 38):
            some = random.sample(range(1, 1 << 32), n)
            self.assertEqual(sorted(differences(sketch(some, 38))), sorted(some))
            if n < 24:
                self.assertEqual(sorted(differences(sketch(some, 23))), sorted(some))
        # Too many is noticed
        for n in (39, 50, 80):
            self.assertIsNone(differences(sketch(random.sample(range(1, 1 << 32), n), 38)))

    def test_a_new_phone_and_the_next_day(self):
        all = []
        for i in range(60):
            long = b"This one is as long as a message can be. " * 4 if i % 9 == 0 else b""
            all += [(0, i % 4, 255, Board.NOW - 9000 + i, f"post {i} ".encode() + long[:140]), (Board.CASA, i % 3, 255, Board.NOW - 9000 + i, b"casa %d" % i),
                    (1, i % 4, (i + 1) % 4, Board.NOW - 9000 + i, "letter {} żółć".format(i).encode())]
        for lose, most, restarts in ((0, 156, 0), (0.3, 156, 0.05), (0.3, 96, 0.05)):
            board = Board(self.lib, all)
            for person in range(4):
                app = board.app(person, None, lose, most, restarts)
                asyncio.run(app.get())
                mine = {n: (r, f, t, d, x.decode()) for n, (r, f, t, d, x) in enumerate(all, 1)
                        if (r != Board.CASA or person < 3) and (r != 1 or person in (f, t))}
                self.assertEqual(app.messages, mine)
                self.assertEqual("Casa" in [r["name"] for r in app.rooms.values()], person < 3)
                # It writes, and somebody else gets only that
                again = board.app(person, app.have(), lose, most, restarts)
                # Never the same text: right after a restart that counts as sent again
                text = f"from {person}, {len(all)}"
                result, number = asyncio.run(again.write(0, text))
                self.assertEqual(result, "kept")
                other = board.app((person + 1) % 4)
                asyncio.run(other.get())
                self.assertEqual(other.messages[number][1:3] + other.messages[number][4:], (person, 255, text))
                self.assertEqual(asyncio.run(again.get()), 0)
                all.append((0, person, 255, other.messages[number][3], text.encode()))

    def test_a_channel_day_by_day(self):
        all = week(600)
        for lose, most in ((0, 156), (0.3, 156), (0.3, 96)):
            board = Board(self.lib, all)
            app = board.app(3, None, lose, most)
            for i, (_, _, _, date, text) in enumerate(all):
                if i % 100 > 5 and not 200 < i < 260:
                    app.heard(Board.PUBLIC, date, text)
            app.heard(Board.PUBLIC, Board.NOW - 5000, b"Max: the board never heard this")
            missing = 601 - len(app.logs[Board.PUBLIC])
            self.assertEqual(asyncio.run(app.get()), missing)
            self.assertEqual({(d, t.encode()) for d, t in app.logs[Board.PUBLIC].values()}, {m[3:] for m in all} | {(Board.NOW - 5000, b"Max: the board never heard this")})
            print(f"  {missing} of 600 were missing: {app.asked} questions, {app.lost} lost, {app.received} bytes")
            # The next time it only asks about today, and what isn't complete
            asked = app.asked
            app.ask = board.app(3).ask
            self.assertEqual(asyncio.run(app.get()), 0)
            self.assertLess(app.asked - asked, 9)
        # A new phone gets the texts at once
        app = Board(self.lib, all).app(0)
        self.assertEqual(asyncio.run(app.get()), 600)
        self.assertEqual({(d, t.encode()) for d, t in app.logs[Board.PUBLIC].values()}, {m[3:] for m in all})

    def test_a_channel_that_the_board_remembers(self):
        for lose, most, restarts in ((0, 156, 0), (0.3, 156, 0.05), (0.3, 96, 0.05)):
            said = [(Board.BOAT, 254, 255, Board.NOW - i * 7000, f"Bob: number {i}".encode()) for i in range(300)]
            board = Board(self.lib, said[::-1] + week(50))
            alice, bob, gina = [board.app(i, None, lose, most, restarts) for i in (0, 1, 3)]
            # Whoever may read it gets the key, and Gina doesn't even know about it
            asyncio.run(alice.hello()), asyncio.run(bob.hello()), asyncio.run(gina.get())
            self.assertEqual(asyncio.run(alice.key(Board.BOAT)), Board.KEY)
            self.assertNotIn(Board.BOAT, gina.rooms)
            with self.assertRaises(Refused):
                asyncio.run(gina.key(Board.BOAT))
            self.assertEqual(gina.logs.keys(), {Board.PUBLIC})
            # Alice's radio missed three of them, on two days
            for i, (_, _, _, date, text) in enumerate(said):
                if i not in (2, 3, 40):
                    alice.heard(Board.BOAT, date, text)
            before = alice.received
            self.assertEqual(asyncio.run(alice.fetch_log(Board.BOAT)), 3)
            if not lose:
                self.assertLess(alice.received - before, 900)
            # Bob writes and the board doesn't hear it, but Alice does
            for app in (bob, alice):
                app.heard(Board.BOAT, Board.NOW - 5, b"Bob: only on the air", mine=app is bob)
            asyncio.run(alice.fetch_log(Board.BOAT))
            p = fingerprint(Board.NOW - 5, b"Bob: only on the air")
            self.assertEqual((alice.extra[Board.BOAT], asyncio.run(alice.hand_in(Board.BOAT))), ({p}, []))
            asyncio.run(bob.get())
            self.assertEqual(len(bob.logs[Board.BOAT]), 301)
            asyncio.run(bob.get())
            self.assertEqual(bob.extra[Board.BOAT], set())
            carol = board.app(2, None, lose, most, restarts)
            asyncio.run(carol.get())
            self.assertIn(p, carol.logs[Board.BOAT])
            # Now the board has it, and nobody has it twice
            again = board.app(0, alice.have(), lose, most, restarts)
            asyncio.run(again.get())
            self.assertEqual((again.extra[Board.BOAT], len(again.logs[Board.BOAT])), (set(), 301))
            asked = again.asked
            self.assertEqual(asyncio.run(again.get()), 0)
            print(f"  nothing new on two channels: {again.asked - asked} questions")

    def test_short_sketches_dont_lie(self):
        # With too many differences one comes out by chance now and then: not with one to spare
        for _ in range(300):
            found = differences(sketch(random.sample(range(1, 1 << 32), random.randrange(6, 30)), 5))
            self.assertTrue(found is None or len(found) == 5)

    def test_the_queue(self):
        for lose, most in ((0, 156), (0.3, 156), (0.3, 96)):
            board = Board(self.lib)
            alice, bob, carol = [board.app(i, None, lose, most) for i in range(3)]
            for app in (alice, bob, carol):
                app.queue = True
                asyncio.run(app.hello())
            # Eighty from Alice to Bob: each one his radio has, but his app only every other
            for i in range(80):
                self.assertEqual(board.overhear(1, 0, os.urandom(2 + 16 * (2 + i % 9)), 1000 + i, ON_RADIO), 1)
            waits = asyncio.run(bob.waiting())
            self.assertEqual([(w[1], w[2], w[3], w[5], w[6]) for w in waits], [(0, 1, ON_RADIO, 1079 - i, 4 + 16 * (2 + (79 - i) % 9)) for i in range(80)])
            self.assertEqual(asyncio.run(alice.waiting()), waits)
            self.assertEqual(asyncio.run(carol.waiting()), [])
            self.assertIn(QUEUE, asyncio.run(bob.hello()))
            asyncio.run(bob.have_these(w[0] for w in waits[::2]))
            left = asyncio.run(bob.waiting())
            self.assertEqual(left, waits[1::2])
            # Alice sees which ones, with the same numbers, and which ones Bob wants again
            self.assertEqual([w[:3] + w[4:] for w in asyncio.run(alice.waiting())], [w[:3] + w[4:] for w in waits])
            self.assertEqual([w[3] for w in asyncio.run(alice.waiting())], [GOT_IT, ON_RADIO] * 40)
            asyncio.run(bob.send_again(w[0] for w in left[1:]))
            self.assertEqual([w[3] for w in asyncio.run(bob.waiting())], [ON_RADIO] + [WANTS_IT] * 39)
            asyncio.run(bob.have_these(w[0] for w in left))
            self.assertNotIn(QUEUE, asyncio.run(bob.hello()))
            self.assertEqual([w[3] for w in asyncio.run(alice.waiting())], [GOT_IT] * 80)
            asyncio.run(alice.seen_these(w[0] for w in waits))
            self.assertNotIn(QUEUE, asyncio.run(alice.hello()))
            # The board heard one, and another it didn't
            self.assertEqual(board.overhear(2, 0, os.urandom(18)), 1)
            self.assertEqual(asyncio.run(alice.was_heard(2, 60, 0, 1, "twelve chars", [77, 78, 79, 80])), "send it again")
            self.assertEqual(asyncio.run(alice.was_heard(2, 60, 0, 1, "short", [77, 78, 79, 80])), "kept")
            self.assertEqual(asyncio.run(alice.was_heard(2, 60, 0, 1, "short", [99])), "send it again")
            self.assertEqual([w[3:4] + w[5:] for w in asyncio.run(alice.waiting())], [(ASKED_FOR, 77, 20)])
            self.assertEqual(asyncio.run(alice.radios(1)), [bytes([2]) * 32])

    def test_leaving_and_reporting(self):
        board = Board(self.lib, [(0, 1, 255, Board.NOW, b"by Bob"), (0, 2, 255, Board.NOW, b"by Carol"), (1, 1, 0, Board.NOW, b"Bob to Alice")])
        alice, bob, carol = [board.app(i) for i in range(3)]
        # Nobody is an admin on this board
        self.assertEqual(asyncio.run(carol.report(1, "spam"))[0], "no such room or person")
        self.assertEqual(asyncio.run(bob.leave("Carol")), "not allowed")
        self.assertEqual(asyncio.run(bob.leave("Bob")), "kept")
        board.pass_time(10)
        bob.tries = 2
        with self.assertRaises(Refused):
            asyncio.run(bob.get())
        for app, texts in ((alice, ["Bob to Alice", "by Carol"]), (carol, ["by Carol"])):
            asyncio.run(app.get())
            self.assertEqual(sorted(m[4] for m in app.messages.values()), texts)

    def test_who_and_delivered(self):
        board = Board(self.lib, [(1, 0, 1, Board.NOW, b"one"), (1, 0, 1, Board.NOW, b"two"), (1, 2, 1, Board.NOW, b"by Carol")])
        alice, bob = board.app(0), board.app(1)
        self.assertEqual(asyncio.run(alice.who([0, 1, 3, 9])), {0: 0, 1: 1, 3: 0})
        self.assertEqual([p["name"] for p in alice.people.values()], ["Alice", "Bob", "Gina"])
        asyncio.run(bob.hello())
        asyncio.run(bob.question(5, bytes([1, 1])))
        self.assertEqual(asyncio.run(alice.who([1])), {1: 2})

    def test_what_is_refused(self):
        board = Board(self.lib)
        with self.assertRaises(Refused):
            asyncio.run(board.app(8).get())
        gina = board.app(3)
        asyncio.run(gina.hello())
        self.assertEqual([asyncio.run(gina.write(r, "hello"))[0] for r in (0, Board.CASA, Board.PUBLIC, 9)], ["kept", "no such room or person", "not allowed", "no such room or person"])

    def test_cleaning_is_the_same(self):
        # The board's own test has the same list
        self.assertEqual(clean("a\nb\u2028c\u202ed\u061ce\x7f\x85f".encode() + b"\xff\0hidden"), b"a b c d e  f ")
        self.assertEqual(fingerprint(0x01000000, b"Hello"), struct.unpack("<I", __import__("hashlib").sha256(b"\0\0\0\1Hello").digest()[:4])[0])


if __name__ == "__main__":
    unittest.main()
