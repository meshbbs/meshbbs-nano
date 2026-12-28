//! The whole bulletin board as one fixed-size value.
//!
//! No heap, no operating system, no `unsafe`. Memory use is `size_of::<Node>()`
//! and is checked when compiling. All input is handled through operations that
//! cannot panic; the release build fails to link if one could.
#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]

pub mod flash;

/// `large` is for Linux and for radios with extra RAM, `medium` for radios with
/// 256 KB in all. `MESSAGES` is how many stay readable: older ones fall off the
/// end.
#[cfg(not(any(feature = "large", feature = "medium")))]
mod size {
    pub const USERS: usize = 128;
    pub const MESSAGES: usize = 1024;
    pub const BYTES: usize = 40 * 1024;
}
#[cfg(all(feature = "medium", not(feature = "large")))]
mod size {
    pub const USERS: usize = 250;
    pub const MESSAGES: usize = 4096;
    pub const BYTES: usize = 84 * 1024;
}
#[cfg(feature = "large")]
mod size {
    pub const USERS: usize = 250;
    pub const MESSAGES: usize = 8192;
    pub const BYTES: usize = 160 * 1024;
}
pub use size::*;
pub const ROOMS: usize = 16;
const QUEUE: usize = 12;
const PART: usize = 150;
const REPLY: usize = PART * 3;
/// Airtime saved up at most, in ms. Refills at 2.5%, so no hour exceeds 5%.
const AIR_MAX: u32 = 90_000;
const AIR_REFILL: u64 = 40;
/// Commands per person per minute, and welcomes to strangers per hour.
const CALLS: u8 = 10;
const WELCOMES: u8 = 6;
/// New radio keys cost nothing, so strangers can't take every place.
const MOST_WAITING: usize = 20;

/// Left out of the program where updates don't come over the air anyway.
const UPDATES: bool = cfg!(any(test, feature = "updates"));

/// Starts every log record. Never occurs in text, so no message can pass for one.
const MARK: u8 = 0xFF;

const NOBODY: u8 = 255;
const LOBBY: u8 = 0;
const MAIL: u8 = 1;

const BANNED: u8 = 0;
const WAITING: u8 = 1;
const MEMBER: u8 = 2;
const AIDE: u8 = 3;
const SYSOP: u8 = 4;

/// The memory budget. Growing past it is a compile error.
const _: () = assert!(core::mem::size_of::<Node>() <= BYTES);

#[derive(Clone, Copy)]
pub struct Now {
    pub ms: u64,
    pub unix: u32,
}

/// Where the log lives: a file, or raw flash.
pub trait Disk {
    fn read(&mut self, at: u32, buf: &mut [u8]) -> usize;
    fn write(&mut self, at: u32, data: &[u8]) -> bool;
}

// Fixed-size text

pub struct Buf<const N: usize> {
    b: [u8; N],
    n: usize,
}

impl<const N: usize> Buf<N> {
    pub const fn new() -> Self {
        Buf { b: [0; N], n: 0 }
    }
    pub fn clear(&mut self) {
        self.n = 0;
    }
    pub fn get(&self) -> &[u8] {
        self.b.get(..self.n).unwrap_or(&[])
    }
    /// Adds all of it, or nothing if it doesn't fit.
    pub fn put(&mut self, s: &[u8]) -> bool {
        let Some(room) = self.b.get_mut(self.n..).and_then(|r| r.get_mut(..s.len())) else { return false };
        copy(room, s);
        self.n += s.len();
        true
    }
    fn num(&mut self, mut v: u32) {
        let mut d = [0u8; 10];
        let mut used = 0;
        for x in d.iter_mut().rev() {
            *x = b'0' + (v % 10) as u8;
            v /= 10;
            used += 1;
            if v == 0 {
                break;
            }
        }
        self.put(d.get(10 - used..).unwrap_or(&[]));
    }
    fn hex(&mut self, v: u8) {
        for n in [v >> 4, v & 15] {
            self.put(&[if n < 10 { b'0' + n } else { b'A' - 10 + n }]);
        }
    }
    fn ago(&mut self, secs: u32) {
        let (n, unit) = match secs {
            0..=3599 => ((secs / 60).max(1), b"m"),
            3600..=86399 => (secs / 3600, b"h"),
            _ => (secs / 86400, b"d"),
        };
        self.num(n);
        self.put(unit);
    }
}

impl<const N: usize> Default for Buf<N> {
    fn default() -> Self {
        Self::new()
    }
}

fn copy(to: &mut [u8], from: &[u8]) {
    for (t, f) in to.iter_mut().zip(from) {
        *t = *f;
    }
}

fn u32at(b: &[u8], at: usize) -> u32 {
    match b.get(at..).and_then(|b| b.get(..4)) {
        Some(&[a, b, c, d]) => u32::from_le_bytes([a, b, c, d]),
        _ => 0,
    }
}

fn byte(b: &[u8], at: usize) -> u8 {
    b.get(at).copied().unwrap_or(0)
}

fn key_at(b: &[u8], at: usize) -> [u8; 32] {
    let mut k = [0; 32];
    copy(&mut k, b.get(at..).unwrap_or(&[]));
    k
}

fn word(s: &[u8]) -> (&[u8], &[u8]) {
    let s = s.trim_ascii();
    let end = s.iter().position(|c| *c == b' ').unwrap_or(s.len());
    let (a, b) = s.split_at_checked(end).unwrap_or((s, &[]));
    (a, b.trim_ascii())
}

/// One line only, and all in one direction: a line break could fake a message
/// from someone else. Unicode has more of those than ASCII.
fn clean(s: &[u8]) -> Buf<160> {
    let mut text = Buf::new();
    for c in s {
        if *c == 0 {
            break;
        }
        let last = |i| byte(&text.b, text.n.wrapping_sub(i));
        let tricky = match (last(2), last(1), *c) {
            (0xE2, 0x80, 0x8E | 0x8F | 0xA8..=0xAE) | (0xE2, 0x81, 0xA6..=0xA9) => 2,
            (_, 0xC2, 0x80..=0x9F) | (_, 0xD8, 0x9C) => 1,
            _ => 0,
        };
        text.n = text.n.saturating_sub(tricky);
        text.put(&[if tricky > 0 || *c < 32 || *c == 127 || *c == MARK { b' ' } else { *c }]);
    }
    text
}

fn until_zero(s: &[u8]) -> &[u8] {
    s.split(|c| *c == 0).next().unwrap_or(&[])
}

fn number(s: &[u8]) -> Option<u32> {
    let s = s.strip_prefix(b"#").unwrap_or(s);
    if s.is_empty() || s.len() > 9 {
        return None;
    }
    s.iter().try_fold(0u32, |n, c| c.is_ascii_digit().then(|| n * 10 + (c - b'0') as u32))
}

fn hash(seed: u32, parts: &[&[u8]]) -> u32 {
    let mut h = seed ^ 0x811C_9DC5;
    for b in parts.iter().copied().flatten() {
        h = (h ^ *b as u32).wrapping_mul(0x0100_0193);
    }
    h
}

fn crc(b: &[u8]) -> u16 {
    b.iter().fold(0xFFFF, |c, x| {
        (0..8).fold(c ^ ((*x as u16) << 8), |c, _| if c & 0x8000 != 0 { (c << 1) ^ 0x1021 } else { c << 1 })
    })
}

/// Time on air for one direct message, in milliseconds. Semtech's formula
/// with MeshCore's preamble (longer for fast rates) and the slowest coding rate.
fn airtime(len: usize, sf: u8, bw: u32) -> u32 {
    let sf = sf.clamp(6, 12) as u32;
    let sym_us = ((1_000_000u64 << sf).checked_div(bw as u64).unwrap_or(0)) as u32;
    // Header, a short path and addresses, then blocks of 16 bytes
    let size = 10 + (len as u32 + 20) / 16 * 16;
    let per_block = 4 * if sym_us >= 16_000 { sf - 2 } else { sf };
    let blocks = (size * 8 + 44 - 4 * sf).div_ceil(per_block.max(1));
    let preamble = if sf <= 8 { 32 } else { 16 };
    ((preamble + 13 + blocks * 8) as u64 * sym_us as u64 / 1000) as u32 + 1
}

/// Overwrite a whole record with zeros. Bare flash can do that too.
fn wipe(disk: &mut impl Disk, at: u32) -> bool {
    let mut head = [0u8; 2];
    disk.read(at, &mut head);
    disk.write(at, [0u8; 260].get(..byte(&head, 1) as usize + 5).unwrap_or(&[]))
}

// State

#[derive(Clone, Copy)]
struct User {
    key: [u8; 32],
    name: [u8; 12],
    level: u8,
    /// What the owner is without being the owner. The log only knows this one.
    was: u8,
    room: u8,
    /// Another key with the same first six bytes was seen: we can no longer
    /// tell the two apart, so neither gets in.
    clash: bool,
}

impl User {
    fn own(&mut self, is: bool) {
        if is && self.level != SYSOP {
            (self.was, self.level) = (self.level, SYSOP);
        } else if !is && self.level == SYSOP {
            self.level = self.was;
        }
    }
}

#[derive(Clone, Copy)]
struct Message {
    id: u32,
    at: u32,
    room: u8,
    from: u8,
    to: u8,
}

struct Out {
    to: [u8; 32],
    text: Buf<PART>,
    /// On delivery: this user has read up to this message in this room.
    user: u8,
    room: u8,
    read: u32,
    /// The next entry continues this reply.
    more: bool,
    report: bool,
}

/// Things to ask the radio, most urgent first.
const QUERY: u8 = 1;
const START: u8 = 2;
const TIME: u8 = 4;
const CONTACTS: u8 = 8;
const RESET: u8 = 16;
const SYNC: u8 = 32;
const SEND: u8 = 64;
const ADVERT: u8 = 128;

struct Mesh {
    since: u64,
    heard: u32,
    unique: u32,
    hops: [u32; 5],
    hubs: [u16; 256],
    recent: [(u32, u32); 128],
    next: u8,
}

pub struct Node {
    users: [User; USERS],
    user_count: u8,
    rooms: [[u8; 16]; ROOMS],
    marks: [[u32; ROOMS]; USERS],
    messages: [Message; MESSAGES],
    last_id: u32,
    log_end: u32,
    seed: u32,

    frame: Buf<176>,
    state: u8,
    want: usize,

    todo: u8,
    busy: u8,
    due: u64,
    failures: u8,
    sf: u8,
    bw: u32,

    queue: [Out; QUEUE],
    head: u8,
    waiting: u8,
    tries: u8,
    flooded: bool,
    in_air: bool,
    sent_at: u32,
    acks: [u32; 4],
    air: u32,
    air_at: u64,
    minute: u32,
    /// The last entry is shared by everyone without an account.
    calls: [u8; USERS + 1],
    welcomes: u8,
    /// A receipt came while the radio was still accepting a repeat.
    early: bool,

    /// The time on the owner's phone, for radios that forget it without power.
    clock: u32,

    /// One message from someone whose full key we are looking up.
    held: Buf<176>,
    held_key: [u8; 32],
    held_matches: u8,
    held_owner: bool,
    seen: [u32; 32],
    seen_next: u8,

    mesh: Mesh,

    /// The radio can open a Wi-Fi network of its own to receive an update.
    can_update: bool,
    /// Who asked for one, until they have been told how.
    updater: [u8; 32],
    update: bool,

    /// False once the radio stopped answering. Restart to recover.
    pub alive: bool,
}

impl Node {
    /// All zeros, so it takes no space in the program file. `boot` does the rest.
    pub const fn new() -> Node {
        const USER: User = User { key: [0; 32], name: [0; 12], level: BANNED, was: BANNED, room: LOBBY, clash: false };
        const MESSAGE: Message = Message { id: 0, at: 0, room: 0, from: 0, to: 0 };
        const OUT: Out = Out {
            to: [0; 32], text: Buf::new(), user: 0, room: 0, read: 0, more: false, report: false,
        };
        Node {
            users: [USER; USERS],
            user_count: 0,
            rooms: [[0; 16]; ROOMS],
            marks: [[0; ROOMS]; USERS],
            messages: [MESSAGE; MESSAGES],
            last_id: 0,
            log_end: 0,
            seed: 0,
            frame: Buf::new(),
            state: 0,
            want: 0,
            todo: 0,
            busy: 0,
            due: 0,
            failures: 0,
            sf: 0,
            bw: 0,
            queue: [OUT; QUEUE],
            head: 0,
            waiting: 0,
            tries: 0,
            flooded: false,
            in_air: false,
            sent_at: 0,
            acks: [0; 4],
            air: 0,
            air_at: 0,
            minute: 0,
            calls: [0; USERS + 1],
            welcomes: 0,
            early: false,
            clock: 0,
            held: Buf::new(),
            held_key: [0; 32],
            held_matches: 0,
            held_owner: false,
            seen: [0; 32],
            seen_next: 0,
            mesh: Mesh { since: 0, heard: 0, unique: 0, hops: [0; 5], hubs: [0; 256], recent: [(0, 0); 128], next: 0 },
            can_update: false,
            updater: [0; 32],
            update: false,
            alive: false,
        }
    }

    // The log. Record: marker, length, kind, body, checksum.

    /// Rebuild everything from the log. A record cut short by a power failure
    /// is ignored and overwritten by the next one.
    pub fn boot(&mut self, disk: &mut impl Disk, seed: u32) {
        self.seed = seed;
        self.todo = QUERY | START | TIME | CONTACTS | SYNC;
        (self.sf, self.bw) = (10, 250_000);
        self.air = AIR_MAX;
        self.alive = true;
        for (r, name) in self.rooms.iter_mut().zip([&b"Lobby"[..], b"Mail"]) {
            copy(r, name);
        }
        let mut at = 0u32;
        let mut rec = [0u8; 260];
        loop {
            let n = disk.read(at, &mut rec);
            if n < 5 {
                break;
            }
            let len = byte(&rec, 1) as usize + 3;
            let body = rec.get(..n).and_then(|r| r.get(..len + 2));
            let ok = body.and_then(|b| b.split_at_checked(len)).filter(|(b, c)| {
                byte(b, 0) == MARK && crc(b).to_le_bytes() == **c
            });
            match ok {
                Some((b, _)) => {
                    let kind = byte(b, 2);
                    self.replay(kind, b.get(3..).unwrap_or(&[]), at);
                    at += len as u32 + 2;
                    self.log_end = at;
                }
                // Deleted or damaged: look for the next good record
                None => {
                    let next = rec.get(1..n).and_then(|r| r.iter().position(|c| *c == MARK));
                    at += next.map_or(n, |p| p + 1) as u32;
                }
            }
        }
    }

    fn replay(&mut self, kind: u8, b: &[u8], at: u32) {
        let (x, y) = (byte(b, 0), byte(b, 1));
        match kind {
            b'U' => {
                if let Some(u) = self.users.get_mut(x as usize) {
                    u.level = y.min(AIDE);
                    u.key = key_at(b, 2);
                    u.name = [0; 12];
                    copy(&mut u.name, b.get(34..).unwrap_or(&[]));
                    self.user_count = self.user_count.max(x.saturating_add(1));
                }
            }
            b'L' => {
                if let Some(u) = self.users.get_mut(x as usize) {
                    u.level = y.min(AIDE);
                }
            }
            b'R' => {
                if let Some(r) = self.rooms.get_mut(x as usize) {
                    copy(r, b.get(1..).unwrap_or(&[]));
                }
            }
            b'M' => {
                if let Some(m) = self.marks.get_mut(x as usize).and_then(|m| m.get_mut(y as usize)) {
                    *m = u32at(b, 2).max(*m);
                }
            }
            // A post, a deleted one, or just the last number
            b'P' | b'X' | b'N' => {
                let id = u32at(b, 0);
                self.last_id = self.last_id.max(id);
                match self.messages.get_mut(id as usize % MESSAGES) {
                    Some(m) if kind == b'P' => {
                        *m = Message { id, at, room: byte(b, 4), from: byte(b, 5), to: byte(b, 6) };
                    }
                    Some(m) if kind == b'X' && m.id == id => m.from = NOBODY,
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn save(&mut self, disk: &mut impl Disk, kind: u8, parts: &[&[u8]]) -> bool {
        let mut r = Buf::<260>::new();
        r.put(&[MARK, 0, kind]);
        for p in parts {
            if !r.put(p) {
                return false;
            }
        }
        let len = r.n - 3;
        if len > 255 {
            return false;
        }
        if let Some(l) = r.b.get_mut(1) {
            *l = len as u8;
        }
        let sum = crc(r.get()).to_le_bytes();
        if !r.put(&sum) || !disk.write(self.log_end, r.get()) {
            return false;
        }
        let at = self.log_end;
        self.log_end += r.n as u32;
        self.replay(kind, r.b.get(3..3 + len).unwrap_or(&[]), at);
        true
    }

    /// Write everything still needed to an empty disk, leaving the past behind.
    /// The oldest messages go too if the result would be larger than `most`.
    /// If this fails, start again from the old one.
    pub fn compact(&mut self, old: &mut impl Disk, new: &mut impl Disk, most: u32) -> bool {
        self.log_end = 0;
        let mut ok = true;
        for i in 0..self.user_count {
            let Some(u) = self.users.get(i as usize).copied() else { break };
            ok &= self.save(new, b'U', &[&[i, u.level], &u.key, &u.name]);
            if let Some(x) = self.users.get_mut(i as usize) {
                x.level = u.level;
            }
            for r in 0..ROOMS as u8 {
                let mark = self.marks.get(i as usize).and_then(|m| m.get(r as usize)).copied().unwrap_or(0);
                if mark > 0 {
                    ok &= self.save(new, b'M', &[&[i, r], &mark.to_le_bytes()]);
                }
            }
        }
        for i in 2..ROOMS as u8 {
            let Some(name) = self.rooms.get(i as usize).copied() else { break };
            if byte(&name, 0) != 0 {
                ok &= self.save(new, b'R', &[&[i], &name]);
            }
        }
        // Numbers are never used twice, even if the newest message was deleted
        ok &= self.save(new, b'N', &[&self.last_id.to_le_bytes()]);
        let mut first = self.last_id + 1;
        let mut size = self.log_end;
        while first > self.last_id.saturating_sub(MESSAGES as u32) + 1 {
            let at = self.messages.get((first - 1) as usize % MESSAGES).map_or(0, |m| m.at);
            let mut head = [0u8; 2];
            old.read(at, &mut head);
            size += byte(&head, 1) as u32 + 5;
            if size > most {
                break;
            }
            first -= 1;
        }
        for id in first..self.last_id + 1 {
            let Some(m) = self.messages.get(id as usize % MESSAGES).copied() else { break };
            if m.id != id || m.from == NOBODY {
                continue;
            }
            let mut rec = [0u8; 260];
            old.read(m.at, &mut rec);
            let len = byte(&rec, 1) as usize;
            ok &= self.save(new, b'P', &[rec.get(3..).and_then(|b| b.get(..len)).unwrap_or(&[])]);
        }
        ok
    }

    pub fn log_size(&self) -> u32 {
        self.log_end
    }

    // Updates, for radios that can receive one

    /// Call this once after `boot` if there is a way to receive an update.
    pub fn can_update(&mut self) {
        self.can_update = true;
    }

    /// True once each time the sysop asks for an update.
    pub fn wants_update(&mut self) -> bool {
        core::mem::take(&mut self.update)
    }

    /// Tell whoever asked for the update how to send it. Only once.
    pub fn tell_updater(&mut self, text: &[u8]) {
        let to = core::mem::take(&mut self.updater);
        if to != [0; 32] {
            self.reply(&to, text, NOBODY, 0, 0, false);
        }
    }

    // Bytes from the radio

    /// Feed received bytes. Commands for the radio are added to `out`.
    pub fn receive(&mut self, data: &[u8], now: Now, disk: &mut impl Disk, out: &mut Buf<512>) {
        for &b in data {
            match self.state {
                0 => self.state = (b == b'>') as u8,
                1 => {
                    self.want = b as usize;
                    self.state = 2;
                }
                2 => {
                    self.want |= (b as usize) << 8;
                    self.frame.clear();
                    self.state = if self.want == 0 || self.want > 176 { 0 } else { 3 };
                }
                _ => {
                    self.frame.put(&[b]);
                    if self.frame.n >= self.want {
                        self.state = 0;
                        let f = core::mem::take(&mut self.frame);
                        self.handle(f.get(), now, disk);
                        self.pump(now, out);
                    }
                }
            }
        }
    }

    /// Do whatever is due. Returns how many milliseconds nothing else will be.
    /// `quiet` means the last wait ended without data: a half frame is dropped.
    pub fn tick(&mut self, now: Now, quiet: bool, out: &mut Buf<512>) -> u32 {
        if quiet {
            self.state = 0;
        }
        let gained = now.ms.saturating_sub(self.air_at) / AIR_REFILL;
        self.air = self.air.saturating_add(gained as u32).min(AIR_MAX);
        self.air_at += gained * AIR_REFILL;
        let minute = (now.ms / 60_000) as u32;
        if minute != self.minute {
            self.minute = minute;
            self.calls = [0; USERS + 1];
            if minute.is_multiple_of(60) {
                self.welcomes = 0;
            }
        }
        // Now and then make sure the radio is still there. Nothing goes on air.
        if now.ms > self.due + 300_000 {
            self.todo |= SYNC;
        }
        if now.ms.saturating_sub(self.mesh.since) > 86_400_000 {
            let m = &mut self.mesh;
            (m.since, m.heard, m.unique) = (now.ms, 0, 0);
            (m.hops, m.hubs) = ([0; 5], [0; 256]);
        }
        if (self.busy != 0 || self.in_air) && now.ms >= self.due {
            if self.busy != 0 {
                self.failures += 1;
                self.alive = self.failures < 3;
            }
            if (self.busy == SEND || self.busy == 0) && !self.early {
                self.missed();
            }
            self.busy = 0;
        }
        self.pump(now, out);
        if self.state != 0 {
            1_000
        } else if self.busy != 0 || self.in_air {
            (self.due.saturating_sub(now.ms) as u32).clamp(1, 60_000)
        } else if self.waiting > 0 {
            5_000
        } else {
            60_000
        }
    }

    fn command(&mut self, what: u8, parts: &[&[u8]], now: Now, out: &mut Buf<512>) {
        let len: usize = parts.iter().map(|p| p.len()).sum();
        out.put(b"<");
        out.put(&(len as u16).to_le_bytes());
        for p in parts {
            out.put(p);
        }
        self.busy = what;
        self.due = now.ms + 5_000;
    }

    fn pump(&mut self, now: Now, out: &mut Buf<512>) {
        if self.busy != 0 {
            return;
        }
        // Lowest set bit: the most urgent thing to do
        let what = self.todo & self.todo.wrapping_neg();
        self.todo &= !what;
        let first = self.queue.get(self.head as usize);
        match what {
            QUERY => self.command(what, &[&[22, 3]], now, out),
            START => self.command(what, &[&[1, 0, 0, 0, 0, 0, 0, 0], b"bbs"], now, out),
            TIME => {
                let time = now.unix.max(self.clock);
                self.command(what, &[&[6], &time.to_le_bytes()], now, out)
            }
            CONTACTS => {
                self.held_matches = 0;
                self.command(what, &[&[4, 0, 0, 0, 0]], now, out)
            }
            RESET => {
                let to = first.map_or([0; 32], |q| q.to);
                self.command(what, &[&[13], &to], now, out)
            }
            SYNC => self.command(what, &[&[10]], now, out),
            ADVERT => {
                let cost = airtime(110, self.sf, self.bw);
                if cost <= self.air {
                    self.air -= cost;
                    self.command(what, &[&[7, 1]], now, out);
                }
            }
            _ => {
                let Some(q) = first.filter(|_| self.waiting > 0 && !self.in_air) else { return };
                let cost = airtime(q.text.n, self.sf, self.bw);
                if cost > self.air {
                    return;
                }
                if self.tries == 0 {
                    self.sent_at = now.unix.max(self.sent_at.wrapping_add(1));
                    self.acks = [0; 4];
                }
                let mut msg = Buf::<176>::new();
                msg.put(&[2, 0, self.tries]);
                msg.put(&self.sent_at.to_le_bytes());
                msg.put(q.to.get(..6).unwrap_or(&[]));
                msg.put(q.text.get());
                self.air -= cost;
                self.command(SEND, &[msg.get()], now, out);
            }
        }
    }

    /// No receipt for the message in the air.
    fn missed(&mut self) {
        self.in_air = false;
        if self.waiting == 0 {
            return;
        }
        self.tries += 1;
        let report = self.queue.get(self.head as usize).is_some_and(|q| q.report);
        if self.tries >= if report || self.flooded { 2 } else { 4 } {
            // Skip the rest of this reply too, so nothing counts as read
            while self.next() {}
        } else if self.tries == 3 {
            self.todo |= RESET;
        }
    }

    fn delivered(&mut self, disk: &mut impl Disk) {
        if let Some(q) = self.queue.get(self.head as usize) {
            let (u, r, id) = (q.user, q.room, q.read.to_le_bytes());
            if q.read > 0 {
                self.save(disk, b'M', &[&[u, r], &id]);
            }
        }
        self.next();
    }

    /// Drop the first queue entry. True if the next one continues it.
    fn next(&mut self) -> bool {
        let more = self.queue.get(self.head as usize).is_some_and(|q| q.more);
        self.head = (self.head + 1) % QUEUE as u8;
        self.waiting = self.waiting.saturating_sub(1);
        self.tries = 0;
        self.flooded = false;
        self.in_air = false;
        self.early = false;
        self.acks = [0; 4];
        more && self.waiting > 0
    }

    fn handle(&mut self, f: &[u8], now: Now, disk: &mut impl Disk) {
        let code = byte(f, 0);
        match code {
            0x82 => {
                let ack = u32at(f, 1);
                if ack != 0 && self.waiting > 0 && self.acks.contains(&ack) {
                    if self.busy == SEND {
                        // Its answer must not be taken for the next message's
                        self.early = true;
                    } else {
                        self.delivered(disk);
                    }
                }
                return;
            }
            0x83 => self.todo |= SYNC,
            0x88 => self.listen(f, now),
            0x80 | 0x8A => self.meet(f, false),
            _ => {}
        }
        if code >= 0x80 || self.busy == 0 {
            return;
        }
        self.failures = 0;
        let was = core::mem::replace(&mut self.busy, 0);
        match (was, code) {
            (CONTACTS, 2 | 3) => {
                if code == 3 {
                    self.meet(f, byte(f, 34) & 1 == 1);
                    // Only people: other bots and repeaters get no answer
                    let same = f.get(1..7) == self.held.get().get(..6);
                    if same && byte(f, 33) == 1 {
                        self.held_key = key_at(f, 1);
                        self.held_owner = byte(f, 34) & 1 == 1;
                        self.held_matches = self.held_matches.saturating_add(1);
                    }
                }
                self.busy = CONTACTS;
                self.due = now.ms + 5_000;
            }
            (CONTACTS, _) => {
                let held = core::mem::take(&mut self.held);
                if self.held_matches == 1 {
                    let key = self.held_key;
                    self.message(&key, None, held.get(), now, disk);
                }
            }
            (START, 5) => {
                self.bw = u32at(f, 52);
                self.sf = byte(f, 56);
            }
            (SEND, _) if self.early => self.delivered(disk),
            (SEND, 6) => {
                if let Some(a) = self.acks.get_mut(self.tries as usize) {
                    *a = u32at(f, 2);
                }
                self.flooded = byte(f, 1) == 1;
                self.in_air = true;
                self.due = now.ms + (u32at(f, 6) as u64).clamp(1_000, 50_000) * 6 / 5;
            }
            (SEND, _) => {
                self.in_air = true;
                self.due = now.ms + 5_000;
            }
            (SYNC, 7 | 16) => {
                self.todo |= SYNC;
                self.incoming(f.get(if code == 16 { 4 } else { 1 }..).unwrap_or(&[]), now, disk);
            }
            (SYNC, 8 | 17 | 27) => self.todo |= SYNC,
            _ => {}
        }
    }

    /// A contact's full key: spot anyone posing as a member's key prefix.
    ///
    /// Contacts starred in the radio's own list are the owner's. Only someone
    /// holding the radio can star one; nothing sent over the air can.
    fn meet(&mut self, f: &[u8], owner: bool) {
        if f.len() < 33 {
            return;
        }
        self.known(&key_at(f, 1), owner.then_some(true));
    }

    fn known(&mut self, key: &[u8; 32], owner: Option<bool>) {
        for u in self.users.iter_mut().take(self.user_count as usize) {
            if u.key == *key {
                if let Some(is) = owner {
                    u.own(is);
                }
            } else if u.key.get(..6) == key.get(..6) {
                u.clash = true;
            }
        }
    }

    /// For radios where people log in: call this for everybody who does, before
    /// passing on what they write. `owner` if they proved to be the owner.
    pub fn login(&mut self, key: &[u8; 32], owner: bool) {
        self.known(key, Some(owner));
    }

    /// Message layout: key prefix (6), path, type, time (4), text.
    fn incoming(&mut self, m: &[u8], now: Now, disk: &mut impl Disk) {
        let id = hash(self.seed, &[m.get(..6).unwrap_or(&[]), m.get(8..).unwrap_or(&[])]);
        if m.len() <= 12 || byte(m, 7) != 0 || self.seen.contains(&id) {
            return;
        }
        // The sender's app repeats a message when our receipt got lost
        if let Some(s) = self.seen.get_mut(self.seen_next as usize % 32) {
            *s = id;
        }
        self.seen_next = self.seen_next.wrapping_add(1);
        let who = self.users.iter().take(self.user_count as usize).position(|u| u.key.get(..6) == m.get(..6));
        match who.and_then(|i| self.users.get(i).map(|u| (i, u))) {
            Some((_, u)) if u.clash || u.level == BANNED => {}
            Some((i, u)) => {
                let key = u.key;
                self.message(&key, Some(i as u8), m, now, disk);
            }
            None => {
                self.held.clear();
                self.held.put(m);
                self.todo |= CONTACTS;
            }
        }
    }

    // Commands

    fn message(&mut self, key: &[u8; 32], who: Option<u8>, m: &[u8], now: Now, disk: &mut impl Disk) {
        let text = clean(m.get(12..).unwrap_or(&[]));
        let text = text.get().trim_ascii();
        let (verb, arg) = word(text.strip_prefix(b"!").unwrap_or(text));
        let mut r = Buf::<REPLY>::new();
        let mut read = 0;
        let mut report = false;
        let is = |w: &[u8]| verb.eq_ignore_ascii_case(w);
        // Too many: silence, since a warning would only add traffic
        match self.calls.get_mut(who.map_or(USERS, |u| u as usize)) {
            Some(n) if *n < CALLS => *n += 1,
            _ => return,
        }

        let theirs = u32at(m, 8);
        let owner = who.and_then(|u| self.users.get(u as usize)).is_some_and(|u| u.level == SYSOP);
        if owner && theirs > now.unix.saturating_add(120) {
            self.clock = theirs;
            self.todo |= TIME;
        }

        if is(b"PING") {
            r.put(b"pong");
            if byte(m, 6) != 0xFF {
                r.put(b", hops: ");
                r.num(byte(m, 6) as u32 & 63);
            }
        } else if is(b"MESH") {
            report = true;
            self.summary(now, &mut r);
        } else if let Some(u) = who {
            read = self.member(u, verb, arg, now, disk, &mut r);
        } else if is(b"REGISTER") {
            self.register(key, arg, disk, &mut r);
        } else if self.welcomes < WELCOMES {
            // Limited, so two bots can't greet each other forever
            self.welcomes += 1;
            r.put(b"New here? REGISTER <name>. Also: MESH, PING");
        }
        let room = who.and_then(|u| self.users.get(u as usize)).map_or(0, |u| u.room);
        self.reply(key, r.get(), who.unwrap_or(NOBODY), room, read, report);
    }

    /// Queue a reply, split into messages. Nothing is ever cut off.
    fn reply(&mut self, to: &[u8; 32], mut text: &[u8], user: u8, room: u8, read: u32, report: bool) {
        // Leave space for the longest reply, so one is never queued by halves
        if self.waiting as usize + 4 > QUEUE {
            return;
        }
        while !text.is_empty() {
            let mut end = text.len().min(PART);
            // Not inside a character
            while end > 0 && end < text.len() && byte(text, end) & 0xC0 == 0x80 {
                end -= 1;
            }
            let Some((part, rest)) = text.split_at_checked(end.max(1)) else { return };
            let slot = (self.head as usize + self.waiting as usize) % QUEUE;
            let Some(q) = self.queue.get_mut(slot) else { return };
            q.to = *to;
            q.text.clear();
            q.text.put(part);
            (q.user, q.room, q.report) = (user, room, report);
            q.more = !rest.is_empty();
            q.read = if rest.is_empty() { read } else { 0 };
            self.waiting += 1;
            text = rest;
        }
    }

    fn find(&self, name: &[u8]) -> Option<u8> {
        let mut want = [0; 12];
        copy(&mut want, name);
        if name.is_empty() || name.len() > 12 {
            return None;
        }
        self.users
            .iter()
            .take(self.user_count as usize)
            .position(|u| u.name.eq_ignore_ascii_case(&want))
            .map(|i| i as u8)
    }

    fn register(&mut self, key: &[u8; 32], name: &[u8], disk: &mut impl Disk, r: &mut Buf<REPLY>) {
        let fine = (3..=12).contains(&name.len())
            && name.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'-' || *c == b'_');
        let waiting = self.users.iter().filter(|u| u.level == WAITING).count();
        let no: &[u8] = if !fine {
            b"REGISTER <name>: 3-12 letters or digits"
        } else if self.find(name).is_some() {
            b"That name is taken."
        } else if !self.held_owner && waiting >= MOST_WAITING {
            b"Too many people are waiting to join. Try again later."
        } else {
            b""
        };
        if !no.is_empty() {
            r.put(no);
            return;
        }
        // Once the board is full, someone banned before ever being let in leaves
        // their place to others. Until then the ban is worth more.
        let full = self.user_count as usize >= USERS;
        let used = (0..self.user_count).find(|i| full && self.never_in(*i));
        let place = used.unwrap_or(self.user_count);
        if place as usize >= USERS || !self.save(disk, b'U', &[&[place, WAITING], key, name]) {
            r.put(b"Sorry, no space for new members.");
        } else if let Some(u) = self.users.get_mut(place as usize) {
            (u.room, u.clash) = (LOBBY, false);
            if self.held_owner {
                u.own(true);
                r.put(b"Welcome, sysop. H = help");
            } else {
                r.put(b"Welcome! An aide must approve you first.");
            }
        }
    }

    /// Banned, and never read or wrote anything, so nothing refers to them.
    fn never_in(&self, u: u8) -> bool {
        self.users.get(u as usize).is_some_and(|x| x.level == BANNED)
            && self.marks.get(u as usize).is_some_and(|m| m.iter().all(|n| *n == 0))
            && !self.messages.iter().any(|m| m.id > 0 && (m.from == u || m.to == u))
    }

    fn unread(&self, u: u8, room: u8) -> impl Iterator<Item = &Message> {
        let mark = self.marks.get(u as usize).and_then(|m| m.get(room as usize)).copied().unwrap_or(0);
        self.in_room(u, room).filter(move |m| m.id > mark && m.from != u)
    }

    /// Messages this user may see in this room, oldest first.
    fn in_room(&self, u: u8, room: u8) -> impl Iterator<Item = &Message> {
        let first = self.last_id.saturating_sub(MESSAGES as u32) + 1;
        (first..self.last_id + 1).filter_map(move |id| {
            let m = self.messages.get(id as usize % MESSAGES)?;
            let mine = room != MAIL || m.to == u || m.from == u;
            (m.id == id && m.room == room && mine && m.from != NOBODY).then_some(m)
        })
    }

    fn name(&self, u: u8) -> &[u8] {
        until_zero(self.users.get(u as usize).map_or(&[], |u| &u.name))
    }

    fn room_name(&self, i: u8) -> &[u8] {
        until_zero(self.rooms.get(i as usize).map_or(&[], |r| r))
    }

    /// Adds one message to the reply. False if it doesn't fit.
    fn show(&self, m: &Message, now: Now, disk: &mut impl Disk, r: &mut Buf<REPLY>) -> bool {
        let mut rec = [0u8; 260];
        disk.read(m.at, &mut rec);
        let len = byte(&rec, 1) as usize;
        let body = rec.get(3..).and_then(|b| b.get(..len)).unwrap_or(&[]);
        let mut line = Buf::<220>::new();
        line.put(b"#");
        line.num(m.id);
        line.put(b" ");
        line.put(self.name(m.from));
        line.put(b" ");
        line.ago(now.unix.saturating_sub(u32at(body, 7)));
        line.put(b": ");
        line.put(body.get(11..).unwrap_or(&[]));
        line.put(b"\n");
        // Keep space for the "more" hint
        r.n + line.n + 16 <= REPLY && r.put(line.get())
    }

    /// Returns the message number to mark as read once this reply arrives.
    fn member(&mut self, u: u8, verb: &[u8], arg: &[u8], now: Now, disk: &mut impl Disk, r: &mut Buf<REPLY>) -> u32 {
        let Some(&User { level, room, .. }) = self.users.get(u as usize) else { return 0 };
        let is = |w: &[u8]| verb.eq_ignore_ascii_case(w);
        if level < MEMBER {
            r.put(b"Waiting for an aide to approve you.");
            return 0;
        }
        if is(b"M") {
            self.enter(u, MAIL);
            return self.read_new(u, MAIL, now, disk, r);
        } else if is(b"N") {
            return self.read_new(u, room, now, disk, r);
        } else if is(b"G") {
            let next = (0..ROOMS as u8).map(|i| (room + i) % ROOMS as u8).find(|i| self.unread(u, *i).next().is_some());
            let next = next.unwrap_or(room);
            self.enter(u, next);
            r.put(b"[");
            r.put(self.room_name(next));
            r.put(b"]\n");
            return self.read_new(u, next, now, disk, r);
        } else if is(b"R") {
            let from = number(arg).unwrap_or(u32::MAX);
            let count = self.in_room(u, room).filter(|m| m.id <= from).count();
            for n in (1..=4).rev() {
                r.clear();
                let mut last = self.in_room(u, room).filter(|m| m.id <= from).skip(count.saturating_sub(n));
                if last.all(|m| self.show(m, now, disk, r)) {
                    break;
                }
            }
            if count == 0 {
                r.put(b"No messages here.");
            }
        } else if is(b"K") {
            for i in 0..ROOMS as u8 {
                if self.room_name(i).is_empty() {
                    continue;
                }
                r.num(i as u32 + 1);
                r.put(b" ");
                r.put(self.room_name(i));
                let new = self.unread(u, i).count() as u32;
                if new > 0 {
                    r.put(b" +");
                    r.num(new);
                }
                r.put(if i == room { b"<\n" } else { b"\n" });
            }
        } else if is(b"C") {
            let by_name = |i: &u8| self.room_name(*i).eq_ignore_ascii_case(arg);
            let i = number(arg).map(|n| u8::try_from(n.wrapping_sub(1)).unwrap_or(NOBODY)).or((0..ROOMS as u8).find(by_name));
            match i.filter(|i| !self.room_name(*i).is_empty()) {
                Some(i) => {
                    self.enter(u, i);
                    r.put(self.room_name(i));
                    r.put(b": ");
                    r.num(self.unread(u, i).count() as u32);
                    r.put(b" new");
                }
                None => {
                    r.put(b"No such room. K lists them.");
                }
            }
        } else if is(b"E") {
            self.post(u, room, arg, now, disk, r);
        } else if is(b"D") {
            let id = number(arg).unwrap_or(0);
            let m = self.in_room(u, room).find(|m| m.id == id).copied();
            match m.filter(|m| m.from == u || room == MAIL || level >= AIDE) {
                Some(m) if self.erase(&m, disk) => r.put(b"Deleted."),
                _ => r.put(b"You can't delete that."),
            };
        } else if is(b"W") {
            r.put(self.name(u));
            r.put(b" in ");
            r.put(self.room_name(room));
        } else if level >= AIDE && is(b"P") {
            r.put(b"Waiting:");
            for i in 0..self.user_count {
                if self.users.get(i as usize).is_some_and(|u| u.level == WAITING) && r.n < PART - 13 {
                    r.put(b" ");
                    r.put(self.name(i));
                }
            }
        } else if (level >= AIDE && (is(b"V") || is(b"BAN"))) || (level >= SYSOP && is(b".A")) {
            match self.find(arg) {
                Some(p) if self.users.get(p as usize).is_some_and(|p| p.level < level) => {
                    let to = if is(b"V") { MEMBER } else if is(b".A") { AIDE } else { BANNED };
                    self.save(disk, b'L', &[&[p, to]]);
                    r.put(b"Done.");
                }
                _ => {
                    r.put(b"You can't do that.");
                }
            }
        } else if level >= SYSOP && is(b".AD") {
            self.todo |= ADVERT;
            r.put(b"Announced to the network.");
        } else if level >= SYSOP && UPDATES && self.can_update && is(b".UP") {
            // The answer comes once the network is open
            self.updater = self.users.get(u as usize).map_or([0; 32], |u| u.key);
            self.update = true;
        } else if level >= SYSOP && is(b".C") {
            let free = (2..ROOMS as u8).find(|i| self.room_name(*i).is_empty());
            let taken = (0..ROOMS as u8).any(|i| self.room_name(i).eq_ignore_ascii_case(arg));
            match free.filter(|_| !taken && (1..=15).contains(&arg.len())) {
                Some(i) if self.save(disk, b'R', &[&[i], arg]) => r.put(b"Done."),
                _ => r.put(b".C <name>: new, 1-15 letters"),
            };
        } else {
            r.put(b"K rooms, C <n> enter, N new, G next, E <text> post, R [id] back, M mail, D <id> delete, W me, MESH, PING");
            if level >= AIDE {
                r.put(b", P waiting, V|BAN <name>");
            }
            if level >= SYSOP {
                r.put(b", .A <name> aide, .C <name> new room, .AD announce");
                if UPDATES && self.can_update {
                    r.put(b", .UP update");
                }
            }
        }
        0
    }

    fn enter(&mut self, u: u8, room: u8) {
        if let Some(u) = self.users.get_mut(u as usize) {
            u.room = room;
        }
    }

    fn read_new(&self, u: u8, room: u8, now: Now, disk: &mut impl Disk, r: &mut Buf<REPLY>) -> u32 {
        let (mut last, mut left) = (0, 0);
        for m in self.unread(u, room) {
            if left == 0 && self.show(m, now, disk, r) {
                last = m.id;
            } else {
                left += 1;
            }
        }
        if last == 0 {
            r.put(b"Nothing new.");
        } else if left > 0 {
            r.put(b"+");
            r.num(left);
            r.put(b" more: N");
        }
        last
    }

    fn post(&mut self, u: u8, room: u8, arg: &[u8], now: Now, disk: &mut impl Disk, r: &mut Buf<REPLY>) {
        let (to, text) = if room == MAIL {
            let (name, text) = word(arg);
            (self.find(name), text)
        } else {
            (Some(NOBODY), arg)
        };
        let id = self.last_id + 1;
        let done = match to {
            Some(to) if !text.is_empty() => {
                self.save(disk, b'P', &[&id.to_le_bytes(), &[room, u, to], &now.unix.to_le_bytes(), text])
            }
            _ => false,
        };
        if done {
            r.put(b"Posted #");
            r.num(id);
        } else {
            r.put(if room == MAIL { b"E <name> <text>" } else { b"E <text>" });
        }
    }

    /// Overwrites the text in the log, so deleted means gone, unless a file system
    /// below keeps old bytes.
    fn erase(&mut self, m: &Message, disk: &mut impl Disk) -> bool {
        self.save(disk, b'X', &[&m.id.to_le_bytes()]) && wipe(disk, m.at)
    }

    // Network statistics: adverts from repeaters and room servers only

    fn listen(&mut self, f: &[u8], now: Now) {
        self.mesh.heard = self.mesh.heard.saturating_add(1);
        let raw = f.get(3..).unwrap_or(&[]);
        let head = byte(raw, 0);
        let at = if head & 3 == 0 { 5 } else { 1 };
        let len = byte(raw, at);
        let (width, hops) = ((len >> 6) as usize + 1, len as usize & 63);
        let rest = raw.get(at + 1..).unwrap_or(&[]);
        let Some((path, body)) = rest.split_at_checked(width * hops) else { return };
        // Flooded, an advert, and sent by infrastructure rather than a person
        if width > 3 || head & 3 > 1 || (head >> 2) & 15 != 4 || !matches!(byte(body, 100) & 15, 2 | 3) {
            return;
        }
        let print = hash(self.seed, &[body]);
        let secs = (now.ms / 1000) as u32;
        let m = &mut self.mesh;
        if m.recent.iter().any(|(p, t)| *p == print && *t != 0 && secs.wrapping_sub(*t) < 300) {
            return;
        }
        if let Some(r) = m.recent.get_mut(m.next as usize % 128) {
            *r = (print, secs.max(1));
        }
        m.next = m.next.wrapping_add(1);
        m.unique += 1;
        if let Some(h) = m.hops.get_mut(hops.min(4)) {
            *h += 1;
        }
        let ids = || path.iter().step_by(width.max(1));
        for (i, id) in ids().enumerate() {
            if !ids().take(i).any(|x| x == id) {
                if let Some(h) = m.hubs.get_mut(*id as usize) {
                    *h = h.saturating_add(1);
                }
            }
        }
    }

    fn summary(&self, now: Now, r: &mut Buf<REPLY>) {
        let m = &self.mesh;
        r.put(b"Mesh ");
        r.ago((now.ms.saturating_sub(m.since) / 1000) as u32);
        r.put(b": RX ");
        r.num(m.heard);
        r.put(b", adverts ");
        r.num(m.unique);
        r.put(b"\nHops");
        for (i, n) in m.hops.iter().enumerate() {
            r.put(b" ");
            r.num(i as u32);
            r.put(if i == 4 { b"+:" } else { b":" });
            r.num(*n);
        }
        let mut below = u16::MAX;
        for _ in 0..4 {
            let best = m.hubs.iter().copied().filter(|n| *n < below).max().unwrap_or(0);
            if best == 0 {
                break;
            }
            if below == u16::MAX {
                r.put(b"\nHubs");
            }
            for (id, _) in m.hubs.iter().enumerate().filter(|(_, n)| **n == best).take(2) {
                if r.n + 8 > PART {
                    return;
                }
                r.put(b" ");
                r.hex(id as u8);
                r.put(b" ");
                r.num((best as u32 * 100).checked_div(m.unique).unwrap_or(0));
                r.put(b"%");
            }
            below = best;
        }
    }
}

impl Default for Node {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests;
