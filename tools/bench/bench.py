#!/usr/bin/env python3
"""What the board costs a radio with an nRF52840: python3 tools/bench/bench.py [--profile]

Runs the board as it is built for the radio, on an emulated Cortex-M4 (QEMU), with a chip
full of accounts and messages. Needs qemu-system-arm, arm-none-eabi-g++ (or the path of one
in ARM_GPP), and `rustup target add thumbv7em-none-eabihf`.

Instructions are counted exactly. The milliseconds are an estimate, which nobody has compared
with a real radio yet: see time().
"""
import argparse, collections, os, random, re, struct, subprocess, sys, tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
BOARD = os.path.join(HERE, "..", "..", "board")
SIZE, SECTOR = 2097152 - 16384, 4096
NOW, DAY = 1_800_000_000, 86400
LOBBY, MAIL, STAFF, TEAM, PUBLIC = range(5)
USER, ADMIN = 1, 3


def record(kind, body):
    r = bytes([0xFF, len(body)]) + kind + body
    c = 0xFFFF
    for x in r:
        c ^= x << 8
        for _ in range(8):
            c = (c << 1 ^ 0x1021 if c & 0x8000 else c << 1) & 0xFFFF
    return r + struct.pack("<H", c)


def chip(people, mails, posts, public, rooms, seed=1):
    """A chip with a log: accounts, rooms, messages, and how far everybody has read."""
    dice = random.Random(seed)
    words = "see you at the station tomorrow morning żółw ciao we are fine here the river is high again bring water and batteries".split()
    text = lambda n: " ".join(dice.choice(words) for _ in range(max(1, int(dice.gauss(n, n / 2))))).encode()[:140]
    log = []
    for i in range(people):
        log.append(record(b"U", bytes([i, ADMIN if i < 5 else 2]) + struct.pack("<I", i + 1) + b"\x5a" * 28 + b"user%d" % i))
        if i < people * 4 // 5:
            log.append(record(b"F", bytes([i, USER])))
    names = [(STAFF, b"Staff", 1), (TEAM, b"Team", 1), (PUBLIC, b"#Public", 2)] + [(r, b"Room%d" % r, 0) for r in range(5, rooms)]
    for r, name, kind in names:
        log += [record(b"K", bytes([r, kind]))] * bool(kind) + [record(b"R", bytes([r]) + name)]
    kinds = [MAIL] * mails + [PUBLIC] * public + [dice.choice([LOBBY, STAFF, TEAM, *range(5, rooms)]) for _ in range(posts)]
    dice.shuffle(kinds)
    boxes = collections.Counter()
    for n, room in enumerate(kinds, 1):
        date = NOW - 7 * DAY + (n - 1) * 7 * DAY // len(kinds)
        by, to = dice.randrange(people), 255
        if room == MAIL:
            to = dice.choice([x for x in range(people) if boxes[x] < 780 and x != by]) if people > 1 else 0
            boxes[to] += 1
        body = b"Zoe%d: " % dice.randrange(30) + text(8) if room == PUBLIC else text(8)
        log.append(record(b"P", struct.pack("<IBBBI", n, room, 254 if room == PUBLIC else by, to, date) + body))
    # Nearly everybody has read nearly everything
    for i in range(people):
        for r in range(rooms):
            log.append(record(b"M", bytes([i, r]) + struct.pack("<I", max(1, len(kinds) - (dice.randrange(40) if dice.random() < 0.2 else 0)))))
        log.append(record(b"W", bytes([i]) + struct.pack("<I", NOW - DAY)))
    log, half = b"".join(log), (SIZE // 2 // SECTOR - 1) * SECTOR
    assert len(log) < half * 3 // 4, "that needs more than the chip has"
    start = b"NanoBBS1" + struct.pack("<II", 1, 0xFFFFFFFE)
    return (start.ljust(SECTOR, b"\xff") + log).ljust(SIZE, b"\xff"), len(log)


BOARDS = {
    "A family": dict(people=6, mails=150, posts=250, public=0, rooms=5),
    "A village": dict(people=60, mails=600, posts=700, public=700, rooms=8),
    "Everything full": dict(people=250, mails=2500, posts=595, public=1000, rooms=16),
}


def time(instructions, reads, bytes_read):
    """Milliseconds on the nRF52840: 64 MHz, assuming 1.6 cycles for an instruction, and the
    chip at 16 MHz with one data line. Without the time the chip needs to write and erase."""
    return instructions * 1.6 / 64e3 + reads * 0.03 + bytes_read * 8 / 16e3


def build(out, lib, profile):
    gpp = os.environ.get("ARM_GPP", "arm-none-eabi-g++")
    flags = "-mcpu=cortex-m4 -mthumb -mfloat-abi=hard -mfpu=fpv4-sp-d16 -Os -w -fno-exceptions -fno-rtti -fno-threadsafe-statics -ffreestanding -nostartfiles".split()
    subprocess.run([gpp, *flags, *([f"-DPROFILE={profile}"] if profile else []), "-T", HERE + "/bench.ld", HERE + "/bench.cpp", lib, "-o", out + "/bench.elf"], check=True)


def run(out, image):
    with open(out + "/chip.bin", "wb") as f:
        f.write(image)
    r = subprocess.run(["qemu-system-arm", "-M", "mps2-an386", "-cpu", "cortex-m4", "-nographic", "-icount", "shift=0,sleep=off", "-semihosting-config", "enable=on,target=native",
                        "-kernel", out + "/bench.elf", "-device", f"loader,file={out}/chip.bin,addr=0x21000000,force-raw=on"], stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=1500)
    return (r.stderr + r.stdout).splitlines()


def main():
    p = argparse.ArgumentParser()
    p.add_argument("--lib", help="a libglue.a that is built already")
    p.add_argument("--only", help="only this board, for example village")
    p.add_argument("--profile", action="store_true", help="also show which functions take the time")
    o = p.parse_args()
    out, lib = tempfile.mkdtemp(), o.lib
    if not lib:
        env = dict(os.environ, CARGO_PROFILE_RELEASE_DEBUG="line-tables-only") if o.profile else os.environ
        subprocess.run("cargo rustc -q --locked --release -p glue --features medium,flash --crate-type staticlib --target thumbv7em-none-eabihf".split(), cwd=BOARD, env=env, check=True)
        lib = BOARD + "/target/thumbv7em-none-eabihf/release/libglue.a"
    build(out, lib, 251 if o.profile else 0)
    for name, what in BOARDS.items():
        if o.only and o.only not in name.lower():
            continue
        image, size = chip(**what)
        print(f"\n## {name}\n\n{what['people']} accounts, {what['mails'] + what['posts'] + what['public']} messages ({what['mails']} private, {what['public']} on #Public), {what['rooms']} rooms, log of {size // 1024} KB\n")
        print("| | Instructions | Longest call | From the chip | Time, about | Stack |\n|---|--:|--:|--:|--:|--:|")
        places, last = collections.Counter(), None
        for line in run(out, image) + ["end|0"]:
            if line.startswith("@"):
                at, n = line[1:].split("|")
                places[int(at, 16)] += int(n)
                continue
            if last and places:
                show(out, places)
            places, last = collections.Counter(), line
            f = line.split("|")
            if len(f) == 8:
                a, longest, reads, size, writes, erased, stack = map(int, f[1:])
                print(f"| {f[0]} | {a:,} | {longest:,} | {size / 1024:.0f} KB | {time(a, reads, size):.1f} ms | {stack} |" + (f" {writes} written, {erased} erased" if erased else ""))
            elif f[0] != "end":
                print(line, file=sys.stderr)


def show(out, places):
    """The functions, also those that the compiler put into others."""
    tool = re.sub(r"g\+\+$", "addr2line", os.environ.get("ARM_GPP", "arm-none-eabi-g++"))
    at = sorted(places)
    lines = subprocess.run([tool, "-a", "-i", "-f", "-C", "-e", out + "/bench.elf", *map(hex, at)], capture_output=True, text=True).stdout.splitlines()
    inner, outer, now = collections.Counter(), collections.Counter(), None
    stacks = {}
    for i, l in enumerate(lines):
        if l.startswith("0x"):
            now = int(l, 16)
            stacks[now] = []
        elif now is not None and (i + 1 < len(lines)) and re.search(r":(\d+|\?)( \(.*\))?$", lines[i + 1]):
            stacks[now].append((l, os.path.basename(lines[i + 1].split(" (")[0])))
    ours = re.compile(r"^(lib|sync|flash|chip|bench)\.(rs|cpp):")
    for a, n in places.items():
        s = stacks.get(a) or [("?", "?")]
        mine = [x for x in s if ours.match(x[1])] or s
        inner[f"{re.sub(r'<.*?>|::h[0-9a-f]+$', '', mine[0][0])[-40:]} ({mine[0][1]})"] += n
        outer[re.sub(r"::h[0-9a-f]+$", "", s[-1][0])[-60:]] += n
    total = sum(places.values())
    for what, all in (("by line", inner), ("by function", outer)):
        print("  " + what + ": " + ", ".join(f"{100 * n // total}% {f}" for f, n in all.most_common(6) if n * 50 > total))


if __name__ == "__main__":
    main()
