//! The whole bulletin board as one fixed-size value.
//!
//! No heap, no operating system, no `unsafe`. Memory use is `size_of::<Node>()`
//! and is checked when compiling. All input is handled through operations that
//! cannot panic; the release build fails to link if one could.
#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]

pub mod flash;
pub mod sync;

/// `large` is for Linux and for radios with extra RAM, `medium` for radios with
/// 256 KB in all. `MESSAGES` is about how many stay readable: when there are more,
/// the oldest posts go. `MAILS` of them can be private ones, which never do, and
/// `MAILBOX` of those for the same person.
#[cfg(not(any(feature = "large", feature = "medium")))]
mod size {
    pub const USERS: usize = 128;
    pub const ROOMS: usize = 8;
    pub const MESSAGES: usize = 1024;
    pub const MAILS: usize = 400;
    pub const MAILBOX: usize = 300;
    pub const BYTES: usize = 36 * 1024;
}
#[cfg(all(feature = "medium", not(feature = "large")))]
mod size {
    pub const USERS: usize = 250;
    pub const ROOMS: usize = 16;
    pub const MESSAGES: usize = 4096;
    pub const MAILS: usize = 2500;
    pub const MAILBOX: usize = 800;
    pub const BYTES: usize = 91 * 1024;
}
#[cfg(feature = "large")]
mod size {
    pub const USERS: usize = 250;
    pub const ROOMS: usize = 16;
    pub const MESSAGES: usize = 8192;
    pub const MAILS: usize = 2500;
    pub const MAILBOX: usize = 800;
    pub const BYTES: usize = 160 * 1024;
}
pub use size::*;
const QUEUE: usize = 12;
const PART: usize = 150;
const REPLY: usize = PART * 3;
/// In front of what the board says itself, so that it stands out in every app.
const OWN: &[u8] = "» ".as_bytes();
/// An answer while it is written. Whoever calls the board has the space for it, because
/// some radios have only 4 KB of stack for everything.
pub type Answer = Buf<REPLY>;
/// Airtime saved up at most, in ms. Refills at 2.5%, so no hour exceeds 5%.
const AIR_MAX: u32 = 90_000;
const AIR_REFILL: u64 = 40;
/// Where people log in, posts go out by themselves. That gets 1%, and no hour
/// exceeds 2%.
const HALL_AIR_MAX: u32 = 36_000;
const HALL_AIR_REFILL: u64 = 100;
/// Commands per person per minute, and welcomes to strangers per hour.
const CALLS: u8 = 10;
const WELCOMES: u8 = 12;
/// The sysop's own words for newcomers. How to join has to fit after them.
const GREETING: usize = 100;
const JOIN: &[u8] = b"New here? Write REGISTER and a name";
const WRITE: &[u8] = b"Just write, everyone here can read it.";
/// What "H cmd" says, and from which level on. The last one that fits counts.
const EXPLAINED: [(&[u8], u8, &[u8]); 21] = [
    (b"M", MEMBER, b"M Anna hello: private, only Anna can read it. M: read yours. Everything else you write is public"),
    (b"R", MEMBER, b"R: the last messages again. R 40: those up to number 40, to read further back"),
    (b"D", MEMBER, b"D: shows your last message. D 12: deletes number 12, if it's yours"),
    (b"D", ADMIN, b"D: shows your last message. D 12: deletes number 12, whoever wrote it"),
    (b"K", MEMBER, b"K: lists the rooms. +2 means 2 new messages"),
    (b"C", MEMBER, b"C 3: go to room 3. From then on, what you write goes there"),
    (b"N", MEMBER, b"N: is there anything new? Then it comes"),
    (b"W", MEMBER, b"W: your name, and the room you're in"),
    (b"PING", MEMBER, b"PING: checks that the board hears you"),
    (b"MESH", MEMBER, b"MESH: what this radio hears, repeaters and hops"),
    (b"H", MEMBER, b"H: lists the cmds. H M: explains M"),
    (b"LINK", MEMBER, b"LINK: a code to use your account on another radio too, and a list of your radios"),
    (b"LINK", SYSOP, b"LINK: a code to use your account on another radio too, and a list of your radios. LINK Anna: a code for Anna's account, after a radio was lost"),
    (b"UNLINK", MEMBER, b"UNLINK: this radio leaves your account. UNLINK 2: radio 2 on the list that LINK shows leaves it"),
    (b"ADD", ADMIN, b"ADD Anna: lets Anna in, as a guest"),
    (b"ADD", SYSOP, b"ADD Anna: lets Anna in, as a guest. ADD Anna user: as a user, also later. The same with guest, permguest (the account stays) and admin"),
    (b"BAN", ADMIN, b"BAN Anna: the board stops answering Anna. UNBAN Anna: undoes it"),
    (b"UNBAN", ADMIN, b"UNBAN Anna: the board answers Anna again"),
    (b"USERS", ADMIN, b"USERS: who is waiting to join, and who is banned"),
    (b"USERS", SYSOP, b"USERS: who is waiting to join, then everybody else, and how many days ago they were here"),
    (b"NEWROOM", SYSOP, b"NEWROOM garden: a room for everybody. NEWROOM casa private: only users see it"),
];
/// What a request to join says in the mail of those who can add people.
const REQUEST: &[u8] = b"wants to read and write here";
const _: () = assert!(GREETING + 1 + JOIN.len() <= PART);
/// Where people log in, guests get what they missed: for this many minutes after
/// the last sign of life, and this many messages before they have to ask. Having
/// the room open in the app is a sign of life, see `stay`.
const HERE: u32 = 30;
const HELPING: u8 = 16;
/// Users get private messages, and what is in private rooms, without any of
/// that. Whoever doesn't confirm is tried again after an hour, and after so many
/// times every four hours. In minutes.
const RETRY: u32 = 60;
const RETRIES: u8 = 12;
const RETRY_LATER: u32 = 240;
/// A locked message may be rubbish that no radio confirms. So while somebody is here, so many
/// may fail before the next ones wait too.
const SOON: u8 = 4;
/// A radio that can't open a message says nothing, and neither does one that heard it already. So
/// if it's there and doesn't confirm, more signs of life are no reason to try again. For locked
/// messages these stand in the place of how often it didn't confirm: from `BACK` on it gave a
/// sign of life, and gets a few of them soon. `STUCK`: nothing is left but what was in vain, or a
/// few in a row were. Then it goes on slowly, and it's only back again after so many minutes of
/// silence.
const BACK: u8 = STUCK - SOON;
const STUCK: u8 = 15;
const SILENCE: u8 = 5;
const RETURNED: u8 = 128;
/// Accounts of guests go when nobody uses them. This is counted in quarters of a
/// day that the board was running, because after a restart its clock is wrong.
const QUARTER: u64 = 6 * 3_600_000;
const UNUSED: u16 = 60 * 4;
const WARNING: u16 = 53 * 4;
const UNWANTED: u16 = 7 * 4;
/// New guests in 24 hours.
const JOINERS: usize = 8;
const DAY: u32 = 24 * 60;
/// New members start with a few recent posts, not with the first one ever.
const RECENT: u32 = 10;
/// How many private messages can be from one guest. From anybody else, half of all.
const GUEST_MAILS: usize = 50;
/// Posts go after 90 days, in seconds, when the log is tidied up. But if there are more
/// than 30 days between two messages, the clock may have been wrong. Then the ones
/// before that stay.
const KEPT: u32 = 90 * 86_400;
const JUMP: u32 = 30 * 86_400;
/// The log of a channel is only a copy of what everybody could hear, so it stays for a
/// week, in a fifth of the space, and takes this many messages an hour.
const LOG_KEPT: u32 = 7 * 86_400;
const LOG_SHARE: usize = 5;
const LOG_HOUR: u8 = 100;
const LOG_NAME: &[u8] = b"#Public";
const LOG_ON: u8 = 2;
const LOG_OFF: u8 = 3;
/// Added to these for a channel that only users see.
const LOG_PRIVATE: u8 = 4;
/// So many messages deleted from channels to remember.
const DELETED: usize = if MESSAGES > 2048 { 64 } else { 16 };
/// So many channels besides #Public.
const CHANNELS: usize = 4;
/// The key of the channel that every MeshCore radio has from the start.
const PUBLIC_KEY: [u8; 16] = [0x8b, 0x33, 0x87, 0xe9, 0xc5, 0xcd, 0xea, 0x6a, 0xc9, 0xe5, 0xed, 0xba, 0xa1, 0x15, 0xcd, 0x72];
/// Radios with the same account, for users and for guests. How long a code for one more
/// is good, in minutes, how many can be out at the same time, and how many wrong ones
/// somebody may try.
const RADIOS: usize = 8;
const GUEST_RADIOS: usize = 2;
const CODE_TIME: u32 = 10;
const CODES: usize = 4;
const CODE_TRIES: u8 = 3;
/// New radio keys cost nothing, so strangers can't take every place.
const MOST_WAITING: usize = 20;

/// Left out of the program where updates don't come over the air anyway.
const UPDATES: bool = cfg!(any(test, feature = "updates"));

/// Where nobody logs in, an account is one radio.
const LINKS: bool = cfg!(not(feature = "contact"));

/// Starts every log record. Never occurs in text, so no message can pass for one.
const MARK: u8 = 0xFF;

const NOBODY: u8 = 255;
/// Not known, because the chip can't be read just now. No radio has this number.
const UNREAD: u8 = 254;
/// Whoever wrote what the radio heard on a channel. The name is in the text.
const HEARD: u8 = 254;
/// MeshCore's kind of message that starts with a part of its author's key.
const SIGNED: u8 = 2;
/// What a radio that people log in to says it is.
const ROOM_SERVER: u8 = 3;
/// Whoever logs in first has to hear that it worked, in ms.
const AFTER_LOGIN: u64 = 2_000;
const LOBBY: u8 = 0;
const MAIL: u8 = 1;

const BANNED: u8 = 0;
const WAITING: u8 = 1;
/// Guests and users. What makes the difference is `USER`, so that older versions
/// can still read the log.
const MEMBER: u8 = 2;
const ADMIN: u8 = 3;
const SYSOP: u8 = 4;

/// Knows the password for users, or a sysop said so. Stays for good.
const USER: u8 = 1;
/// A guest who stays for good.
const STICKY: u8 = 2;
/// Was told that the account is about to go.
const WARNED: u8 = 4;
/// Deleted. Only here because posts need an author. Also banned, for older
/// versions that don't know this.
const GONE: u8 = 8;
/// With `GONE`: they wanted to leave, so what they posted goes too, a few at a time, and in
/// the end their name and key.
const LEAVES: u8 = 16;
/// Has an app that says which private messages it has.
const APP: u8 = 32;

/// Locked private messages from one radio to another, which this one overheard and can't open.
/// Kept like a message in this room, plus these two bits, until the app of the recipient has
/// them. Nobody can go there, so it isn't among the rooms.
const QUEUE_ROOM: u8 = 200;
/// The radio of the recipient has it, but the app maybe not yet.
const ON_RADIO: u8 = 1;
/// The app of the sender asked for it to be kept. Anybody can make up a packet, and nobody
/// can check that here. So whatever no app asked for has a small space of its own: so many
/// from one person to another, more if the other radio confirmed them, and so many for all.
/// The oldest makes room, for all of them the oldest of those two people who have the most. So
/// whoever makes up a lot for some doesn't push out what others wrote. If nobody has more
/// than one, the oldest goes after a day, or rubbish could hold all places for months. After
/// so many in an hour, only two people who have just a few get one, after twice as many only
/// those who have none, and after three times as many nobody: the chip has to last.
const ASKED_FOR: u8 = 2;
/// With `ASKED_FOR`: there was more that fits than the app has sent, so it may be from
/// somebody else, and nobody can say that the real one is there.
const UNSURE: u8 = 4;
/// With `ON_RADIO`: the app of the recipient has it. The packet is gone, and what is left is for
/// the app of the sender, so that it doesn't have to guess. In the place of the packet is how
/// long it was. So many at most, and then the oldest goes.
const DONE: u8 = 16;
/// The app of the recipient asked for it. Radios ignore a packet that they heard already, also
/// if they couldn't open it because the sender wasn't among their contacts yet. Then only a new
/// try from the sender helps, whose app has to know that.
const WANTED: u8 = 32;
const MOST_DONE: usize = MESSAGES / 32;
/// Part of `QUEUE_ROOM`, and missing only in memory, never on the chip: the radio of the recipient
/// was there and didn't confirm it. Maybe it can't open it. So all others go first.
const UNTRIED: u8 = 8;
/// The same, and missing if it had its turn: then others of its kind go first.
const TURN: u8 = 64;
const FAVOURS: usize = 20;
const FAVOURS_ON_RADIO: usize = 100;
const ALL_FAVOURS: usize = MESSAGES / 8;
const FAVOURS_HOUR: u16 = 200;
const A_FEW: usize = 5;
/// In the record, after the date: the numbers of up to four receipts, or zeros, then how long
/// the way is and the way, which only the radio understands, and then the packet. All of that
/// without `MARK`, see `unmarked`, which takes one byte more.
const RECEIPTS: usize = 16;
const LOCKED: usize = 11;
/// So long can all of that be.
const LOCK: usize = 255 - LOCKED - 1;
/// As many tries of one message as an app can ask for at once.
const TRIES: usize = 8;
/// So many messages of one Have in one pass.
const AT_ONCE: usize = 32;
/// So many pairs of radios to remember, of which one was told how to add the other.
const INTRODUCED: usize = 16;
/// Among so many of the latest between two people the board looks for the same one.
const LATEST: usize = 3 * TRIES;
/// So many days it waits for a radio, and then for the app.
const WAITS: u32 = 90 * 86_400;
const WAITS_ON_RADIO: u32 = 30 * 86_400;
/// How to tell the radio to send it as it is.
const AS_IT_IS: u8 = 0x7F;
/// So many messages are deleted in one step, and how long until the next one, in ms.
const STEP: usize = 4;
const STEP_WAIT: u32 = 200;

/// How somebody logged in.
#[derive(Clone, Copy, PartialEq)]
pub enum Role {
    Guest,
    User,
    Owner,
}

/// The memory budget. Growing past it is a compile error.
const _: () = assert!(core::mem::size_of::<Node>() <= BYTES);

#[derive(Clone, Copy)]
pub struct Now {
    pub ms: u64,
    pub unix: u32,
}

/// A private message from one person here to another, which the radio heard and can't open.
#[derive(Clone, Copy)]
pub struct Overheard<'a> {
    /// Without its header and path.
    pub packet: &'a [u8],
    /// How it came, for the radio, which gets it back from `locked`.
    pub way: &'a [u8],
    /// The number of the receipt, or 0 if it isn't known.
    pub receipt: u32,
    /// The other radio confirmed it.
    pub on_radio: bool,
    /// So many seconds before now.
    pub ago: u32,
}

/// Where the log lives: a file, or raw flash.
pub trait Disk {
    fn read(&mut self, at: u32, buf: &mut [u8]) -> usize;
    fn write(&mut self, at: u32, data: &[u8]) -> bool;
    /// Something was deleted: no older copy of the log may be left either.
    fn forget(&mut self) -> bool {
        true
    }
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
    /// For a link: letters and digits as they are.
    fn escaped(&mut self, s: &[u8]) {
        for c in s {
            if c.is_ascii_alphanumeric() {
                self.put(&[*c]);
            } else {
                self.put(b"%");
                self.hex(*c);
            }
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
    let n = to.len().min(from.len());
    if let (Some(to), Some(from)) = (to.get_mut(..n), from.get(..n)) {
        to.copy_from_slice(from);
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
    // What four bits do to it. At the start all records go through this
    const FOUR: [u16; 16] = [
        0, 0x1021, 0x2042, 0x3063, 0x4084, 0x50A5, 0x60C6, 0x70E7, 0x8108, 0x9129, 0xA14A, 0xB16B, 0xC18C, 0xD1AD, 0xE1CE, 0xF1EF,
    ];
    let next = |c: u16, x: u8| (c << 4) ^ FOUR.get(((c >> 12) as u8 ^ x & 15) as usize).copied().unwrap_or(0);
    b.iter().fold(0xFFFF, |c, x| next(next(c, x >> 4), *x))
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

/// The same bytes without `MARK`, so that nothing in there can pass for a record of the log,
/// whoever made it up. "Consistent overhead byte stuffing", with the bits turned around.
fn unmarked(raw: &[u8], out: &mut Buf<{ LOCK + 1 }>) -> bool {
    out.clear();
    raw.len() < 254 && raw.split(|b| *b == MARK).all(|part| out.put(&[!(part.len() as u8 + 1)]) && out.put(part))
}

fn marked(coded: &[u8], out: &mut Buf<{ LOCK + 1 }>) -> bool {
    out.clear();
    let mut rest = coded;
    while let Some((n, more)) = rest.split_first() {
        let Some((part, next)) = more.split_at_checked((!*n as usize).wrapping_sub(1)) else { return false };
        if (rest.len() < coded.len() && !out.put(&[MARK])) || !out.put(part) {
            return false;
        }
        rest = next;
    }
    out.n >= RECEIPTS
}

/// What `LOCKED` is about: the receipts, the way, and the packet.
fn parts(raw: &[u8]) -> (&[u8], &[u8], &[u8]) {
    let (receipts, rest) = raw.split_at_checked(RECEIPTS).unwrap_or_default();
    let (way, packet) = rest.split_first().and_then(|(n, rest)| rest.split_at_checked(*n as usize)).unwrap_or_default();
    (receipts, way, packet)
}

/// The first number in there, by which the board knows a message that the app of the sender asked
/// about, or 0. Without reading all of it. None if the chip didn't give all that was asked for:
/// half a number could be the one of another message.
fn first_receipt(m: &Message, disk: &mut impl Disk) -> Option<u32> {
    let mut rec = [0u8; 3 + LOCKED + 5];
    if disk.read(m.at, &mut rec) < rec.len() {
        return None;
    }
    let (head, coded) = rec.split_at(3 + LOCKED);
    if u32at(head, 3) != m.id {
        return Some(0);
    }
    // The same as in `marked`
    let mut left = (!byte(coded, 0)).wrapping_sub(1);
    let mut number = [0u8; 4];
    for (to, from) in number.iter_mut().zip(coded.iter().skip(1)) {
        (*to, left) = if left == 0 { (MARK, (!*from).wrapping_sub(1)) } else { (*from, left - 1) };
    }
    Some(u32::from_le_bytes(number))
}

/// Whether two lists of receipts have one in common. 0 means that nobody knows it.
fn share(a: &[u8], b: &[u8]) -> bool {
    let b = b.as_chunks::<4>().0;
    a.as_chunks::<4>().0.iter().any(|x| *x != [0; 4] && b.contains(x))
}

fn is_locked(room: u8) -> bool {
    LINKS && on_chip(room) & !(ON_RADIO | ASKED_FOR | UNSURE | DONE | WANTED) == QUEUE_ROOM
}

/// The state of a locked message without what is only in memory.
fn on_chip(room: u8) -> u8 {
    room | UNTRIED | TURN
}

/// What counts for the limits of a mailbox. Not what anybody could have made up.
fn is_mail(room: u8) -> bool {
    room == MAIL || (is_locked(room) && room & ASKED_FOR > 0)
}

/// Between two people, so nobody else may see it.
fn is_letter(room: u8) -> bool {
    room == MAIL || is_locked(room)
}

/// Overwrite a whole record with zeros. Bare flash can do that too.
fn wipe(disk: &mut impl Disk, at: u32) -> bool {
    let mut head = [0u8; 2];
    disk.read(at, &mut head);
    disk.write(at, [0u8; 260].get(..byte(&head, 1) as usize + 5).unwrap_or(&[]))
}

// State

/// An account and its radio. For each further radio there is one more, which only stands
/// for that radio: see `of`.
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
    flags: u8,
    /// Plus one: whose radio this is. 0 if it is an account itself. Level and flags are
    /// always the same as there.
    of: u8,
    /// The quarter in which they last did something, and what the log says.
    used: u16,
    noted: u16,
    /// Of an account: plus one, the radio whose app asked something last. 0 if none did.
    last: u8,
    /// The date on their last message, by their own clock. Whatever is older was
    /// recorded and sent again.
    sent: u32,
    /// The same for what their app wrote, but by the clock of their radio.
    wrote: u32,
}

impl User {
    fn is(&self, flag: u8) -> bool {
        self.flags & flag != 0
    }
    /// A user, or more than that.
    fn trusted(&self) -> bool {
        self.is(USER) || self.level >= ADMIN
    }
    /// What the log says. Being the sysop takes the password.
    fn kept(&self) -> u8 {
        if self.level == SYSOP { self.was } else { self.level }
    }
    /// Never deleted for not being used.
    fn stays(&self) -> bool {
        self.trusted() || self.is(STICKY)
    }
    fn own(&mut self, is: bool) {
        if is && self.level != SYSOP {
            (self.was, self.level) = (self.level, SYSOP);
        } else if !is && self.level == SYSOP {
            self.level = self.was;
        }
    }
}

/// All zeros: no message.
#[derive(Clone, Copy)]
struct Message {
    id: u32,
    at: u32,
    room: u8,
    from: u8,
    to: u8,
    /// Of what is in its record.
    len: u8,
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
    /// Whose post this is and when they wrote it, or nobody's: the board's own.
    from: u8,
    at: u32,
}

/// What goes with a text to be sent. See `Out`.
#[derive(Clone, Copy)]
struct About {
    user: u8,
    room: u8,
    read: u32,
    report: bool,
    from: u8,
    at: u32,
}

const ANSWER: About = About { user: NOBODY, room: 0, read: 0, report: false, from: NOBODY, at: 0 };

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
    /// More than that in five minutes would be counted twice.
    recent: [(u32, u32); 64],
    next: u8,
}

/// Some of the accounts, one bit for each.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Accounts([u32; 8]);

impl Accounts {
    fn has(&self, account: u8) -> bool {
        self.0.get(account as usize / 32).is_some_and(|a| a >> (account % 32) & 1 > 0)
    }

    fn set(&mut self, account: u8, on: bool) {
        if let Some(a) = self.0.get_mut(account as usize / 32) {
            let bit = 1 << (account % 32);
            *a = if on { *a | bit } else { *a & !bit };
        }
    }
}

pub struct Node {
    users: [User; USERS],
    user_count: u8,
    rooms: [[u8; 16]; ROOMS],
    marks: [[u32; ROOMS]; USERS],
    /// The first `message_count` are messages, by their numbers. Deleted ones are from
    /// nobody and stay until the space is needed.
    messages: [Message; MESSAGES],
    message_count: u16,
    /// Nothing newer than this was ever in each room, or came for each account. So most of
    /// the time it takes no search to see that nobody is waiting for anything.
    newest: [u32; ROOMS],
    mailed: [u32; USERS],
    last_id: u32,
    /// How large the log may be after tidying up, or 0 if that doesn't matter.
    space: u32,
    /// Codes for another radio: the account plus one, the code, the minute it ends, and
    /// how many wrong ones came. And where new ones come from.
    codes: [(u8, u32, u32, u8); CODES],
    noise: [u8; 32],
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
    /// Something changed since it was sent, see `start_over`.
    again: bool,
    /// Whether what is on its way goes both ways, one after the other.
    both: bool,
    /// The radio took it at least once. And how many times in a row it didn't take a locked one.
    went: bool,
    refused: u8,
    refused_at: u32,
    /// The chip couldn't be read for a locked message, so once more in a minute.
    unread: bool,
    /// The one that was handed on last is from the `wanted` list.
    favoured: bool,
    /// The accounts with a message that the radio here didn't take, and that kept its place. Until it
    /// takes one for them.
    kept: Accounts,
    /// And then it didn't take one again.
    any_order: Accounts,
    /// How much people here wrote since the start, also to each other. Only counted with `LINKS`.
    pub posted: u32,
    sent_at: u32,
    acks: [u32; 4],
    air: u32,
    air_at: u64,
    minute: u32,
    /// The last entry is shared by everyone without an account.
    calls: [u8; USERS + 1],
    /// The same for the questions of apps, and who was told to ask later.
    asked: [u8; USERS],
    /// Messages written by apps: by whom, their own number for it, and ours, or 0 until it is
    /// on the chip. The next message is for this place, minus one.
    written: [(u8, u32, u32); sync::WRITTEN],
    writing: u8,
    written_next: u8,
    welcomes: u8,
    greeting: Buf<GREETING>,
    /// Strangers who were told how to join. Apps log in again and again.
    greeted: [u32; 16],
    greeted_next: u8,

    /// People log in here, as in MeshCore's rooms, so posts can come to them.
    hall: bool,
    /// The minute each of them stops being here, and how much they still get.
    here: [u32; USERS],
    helping: [u8; USERS],
    /// How often in a row they didn't confirm, 15 at most, and the minute of the next try, or 0
    /// if nothing has to wait. Twice, the second time for locked messages: anybody can make
    /// those up, and what is on the board for somebody must not wait because of that.
    failed: [u8; USERS],
    retry: [[u16; 2]; USERS],
    /// So many minutes ago was the last sign of life, also a receipt. 127 is any longer time. With
    /// `RETURNED`, it was silent before that receipt.
    quiet: [u8; USERS],
    /// Private rooms: guests don't get to know about them.
    closed: [bool; ROOMS],
    /// Logs of a channel, only for reading: `LOG_ON`, `LOG_OFF`, or 0 for other rooms. How
    /// much was written in which hour.
    logs: [u8; ROOMS],
    log_hour: u32,
    log_count: [u8; ROOMS],
    /// The same for private messages that no app asked for.
    favours: u16,
    /// The channels besides #Public: which room each one has, or 0, and its key.
    channels: [(u8, [u8; 16]); CHANNELS],
    /// Fingerprints of what was deleted from channels lately, with the date, so that no app
    /// hands it in again. In the order of deleting: the dates are what somebody's radio said.
    deleted: [(u32, u32); DELETED],
    deleted_next: u8,
    /// Who was told how to add whom, see `introduce`. Even numbers: only the words arrived yet.
    introduced: [u32; INTRODUCED],
    introduced_next: u8,
    /// What an app just asked for, the latest at the end. That goes first once.
    wanted: [u32; 8],
    /// Nobody is leaving. After a start that isn't sure.
    settled: bool,
    /// How many messages of the log are from each of 16 days, and their fingerprints XORed:
    /// the first of these days plus one, or 0 if that has to be looked up again.
    days: [(u32, u32); 16],
    days_from: u32,
    days_room: u8,
    /// Quarters of a day so far, and when the last one began.
    quarter: u16,
    quarter_at: u64,
    /// When the latest guests joined, in minutes plus one.
    joined: [u32; JOINERS],
    /// There may be something to hand out, and who is next.
    fresh: bool,
    turn: u8,
    /// The account that got a locked message last. The next one is for another one, if possible.
    handed: u8,
    /// Somebody just logged in: say nothing until this time.
    arrivals: bool,
    hold: u64,

    /// A receipt came while the radio was still accepting a repeat.
    early: bool,

    /// The time on the owner's phone, for radios that forget it without power.
    clock: u32,
    /// The latest date known for sure, and when that was: from the next call on.
    date: u32,
    date_at: Option<u64>,

    /// One message from someone whose full key we are looking up.
    held: Buf<176>,
    held_key: [u8; 32],
    held_matches: u8,
    held_owner: bool,
    held_user: bool,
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
        const NEW: User = User { key: [0; 32], name: [0; 12], level: BANNED, was: BANNED, room: LOBBY, clash: false, flags: 0, of: 0, last: 0, used: 0, noted: 0, sent: 0, wrote: 0 };
        const MESSAGE: Message = Message { id: 0, at: 0, room: 0, from: 0, to: 0, len: 0 };
        const OUT: Out = Out {
            to: [0; 32], text: Buf::new(), user: 0, room: 0, read: 0, more: false, report: false, from: 0, at: 0,
        };
        Node {
            users: [NEW; USERS],
            user_count: 0,
            rooms: [[0; 16]; ROOMS],
            marks: [[0; ROOMS]; USERS],
            messages: [MESSAGE; MESSAGES],
            message_count: 0,
            newest: [0; ROOMS],
            mailed: [0; USERS],
            space: 0,
            codes: [(0, 0, 0, 0); CODES],
            noise: [0; 32],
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
            again: false,
            both: false,
            went: false,
            refused: 0,
            refused_at: 0,
            unread: false,
            favoured: false,
            kept: Accounts([0; 8]),
            any_order: Accounts([0; 8]),
            posted: 0,
            sent_at: 0,
            acks: [0; 4],
            air: 0,
            air_at: 0,
            minute: 0,
            calls: [0; USERS + 1],
            asked: [0; USERS],
            written: [(0, 0, 0); sync::WRITTEN],
            writing: 0,
            written_next: 0,
            welcomes: 0,
            greeting: Buf::new(),
            greeted: [0; 16],
            greeted_next: 0,
            introduced: [0; INTRODUCED],
            introduced_next: 0,
            wanted: [0; 8],
            hall: false,
            here: [0; USERS],
            helping: [0; USERS],
            failed: [0; USERS],
            retry: [[0; 2]; USERS],
            quiet: [0; USERS],
            closed: [false; ROOMS],
            logs: [0; ROOMS],
            log_hour: 0,
            log_count: [0; ROOMS],
            favours: 0,
            channels: [(0, [0; 16]); CHANNELS],
            deleted: [(0, 0); DELETED],
            deleted_next: 0,
            settled: false,
            days: [(0, 0); 16],
            days_from: 0,
            days_room: 0,
            quarter: 0,
            quarter_at: 0,
            joined: [0; JOINERS],
            fresh: false,
            turn: 0,
            handed: 0,
            arrivals: false,
            hold: 0,
            early: false,
            clock: 0,
            date: 0,
            date_at: None,
            held: Buf::new(),
            held_key: [0; 32],
            held_matches: 0,
            held_owner: false,
            held_user: false,
            seen: [0; 32],
            seen_next: 0,
            mesh: Mesh { since: 0, heard: 0, unique: 0, hops: [0; 5], hubs: [0; 256], recent: [(0, 0); 64], next: 0 },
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
        // The log says how old each account is, so the time has to start over too
        self.quarter = 0;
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
            // Only what belongs to it, because the next one may not be near on the disk
            let head = disk.read(at, rec.get_mut(..3).unwrap_or(&mut []));
            let len = byte(&rec, 1) as usize + 3;
            let rest = rec.get_mut(3..len + 2).filter(|_| head == 3).map_or(0, |r| disk.read(at + 3, r));
            let body = rec.get(..3 + rest).and_then(|r| r.get(..len + 2));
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
                    let n = disk.read(at, &mut rec);
                    if n < 5 {
                        break;
                    }
                    let next = rec.get(1..n).and_then(|r| r.iter().position(|c| *c == MARK));
                    at += next.map_or(n, |p| p + 1) as u32;
                }
            }
        }
        for u in 0..self.user_count {
            self.enter(u, self.home(u));
        }
    }

    fn replay(&mut self, kind: u8, b: &[u8], at: u32) {
        let (x, y) = (byte(b, 0), byte(b, 1));
        match kind {
            b'U' => {
                if self.users.get(x as usize).is_some_and(|u| u.key != key_at(b, 2)) {
                    self.disown(x);
                }
                if let Some(u) = self.users.get_mut(x as usize) {
                    u.level = y.min(ADMIN);
                    // Somebody who comes back is still the same person
                    let (sent, wrote) = if u.key == key_at(b, 2) { (u.sent, u.wrote) } else { (0, 0) };
                    u.key = key_at(b, 2);
                    u.name = [0; 12];
                    copy(&mut u.name, b.get(34..).unwrap_or(&[]));
                    (u.flags, u.used, u.noted, u.sent, u.wrote, u.of, u.last) = (0, self.quarter, self.quarter, sent, wrote, 0, 0);
                    self.user_count = self.user_count.max(x.saturating_add(1));
                }
                // Somebody else may have had this place before
                if let Some(m) = self.marks.get_mut(x as usize) {
                    *m = [0; ROOMS];
                }
                self.follow(x);
            }
            // One more radio for account `y`: its key, and up to where private messages and
            // posts don't have to come to it
            b'A' if LINKS && self.users.get(y as usize).is_some_and(|a| a.of == 0 && !a.is(GONE)) => {
                let key = key_at(b, 2);
                self.disown(x);
                // Another radio had this place before, and that one asked last
                let other = self.users.get(x as usize).is_some_and(|u| u.key != key);
                if let Some(a) = self.users.get_mut(y as usize).filter(|a| other && a.last == x.saturating_add(1)) {
                    a.last = 0;
                }
                if let Some(u) = self.users.get_mut(x as usize).filter(|_| x != y && x < HEARD) {
                    let (sent, wrote) = if u.key == key { (u.sent, u.wrote) } else { (0, 0) };
                    (u.key, u.name, u.level, u.was, u.of) = (key, [0; 12], BANNED, BANNED, y + 1);
                    (u.flags, u.last) = (0, 0);
                    (u.used, u.noted, u.sent, u.wrote) = (self.quarter, self.quarter, sent, wrote);
                    self.user_count = self.user_count.max(x + 1);
                    if let Some(m) = self.marks.get_mut(x as usize) {
                        *m = [u32at(b, 38); ROOMS];
                        if let Some(mail) = m.get_mut(MAIL as usize) {
                            *mail = u32at(b, 34);
                        }
                    }
                    self.follow(y);
                }
            }
            // Radio `y` takes the place of the first one of its account, which leaves
            b'C' if LINKS && self.users.get(y as usize).is_some_and(|u| u.of == x + 1) => {
                if let Some((new, old)) = self.users.get(y as usize).copied().zip(self.users.get(x as usize).copied()) {
                    let (level, was) = if new.level == SYSOP { (SYSOP, old.kept()) } else { (old.kept(), old.kept()) };
                    if let Some(u) = self.users.get_mut(x as usize) {
                        *u = User { name: old.name, level, was, of: 0, used: old.used, noted: old.noted, ..new };
                    }
                    if let Some(u) = self.users.get_mut(y as usize) {
                        *u = User { name: [0; 12], level: BANNED, was: BANNED, flags: GONE, of: 0, ..old };
                    }
                    let marks = self.marks.get(y as usize).copied().unwrap_or([0; ROOMS]);
                    if let Some(m) = self.marks.get_mut(x as usize) {
                        *m = marks;
                    }
                }
            }
            b'L' => {
                let recent = self.last_id.saturating_sub(RECENT);
                if let (Some(u), Some(marks)) = (self.users.get_mut(x as usize), self.marks.get_mut(x as usize)) {
                    if u.level < MEMBER && y >= MEMBER && marks.iter().all(|m| *m == 0) {
                        *marks = [recent; ROOMS];
                    }
                    u.level = y.min(ADMIN);
                    if y == BANNED {
                        u.flags &= !(USER | STICKY);
                    }
                }
                self.follow(x);
            }
            b'F' => {
                if let Some(u) = self.users.get_mut(x as usize) {
                    u.flags = y;
                    if u.is(GONE) {
                        (u.level, u.was, u.of) = (BANNED, BANNED, 0);
                    }
                }
                self.follow(x);
            }
            // Last used, how long the board has been running, whether a room is private
            b'D' => {
                if let Some(u) = self.users.get_mut(x as usize) {
                    u.noted = u16::from_le_bytes([y, byte(b, 2)]);
                    u.used = u.noted;
                }
                let account = self.main(x);
                if let Some(u) = self.users.get_mut(account as usize).filter(|_| LINKS && b.len() > 3) {
                    u.last = x.saturating_add(1);
                }
            }
            b'W' => {
                if let Some(u) = self.users.get_mut(x as usize) {
                    u.sent = u32at(b, 1);
                    if b.len() >= 9 {
                        u.wrote = u32at(b, 5);
                    }
                }
                // An app writes something: its own number for that. Ours comes with the message,
                // which is the next one, or was here already when the log was tidied
                if LINKS && b.len() >= 13 {
                    let (own, id) = (u32at(b, 9), if b.len() >= 17 { u32at(b, 13) } else { 0 });
                    let there = self.written.iter().position(|w| w.2 > 0 && (w.0, w.1) == (x, own));
                    let at = there.unwrap_or(self.written_next as usize % sync::WRITTEN);
                    if there.is_none() {
                        self.written_next = self.written_next.wrapping_add(1);
                    }
                    if let Some(w) = self.written.get_mut(at) {
                        *w = (x, own, id);
                    }
                    self.writing = if id == 0 { at as u8 + 1 } else { 0 };
                }
            }
            b'T' => {
                self.quarter = u16::from_le_bytes([x, y]);
                self.later(u32at(b, 2));
            }
            b'K' if x > MAIL => {
                if let (Some(c), Some(l)) = (self.closed.get_mut(x as usize), self.logs.get_mut(x as usize)) {
                    let log = matches!(y & !LOG_PRIVATE, LOG_ON | LOG_OFF);
                    (*c, *l) = (y == 1 || (log && y & LOG_PRIVATE > 0), if log { y & !LOG_PRIVATE } else { 0 });
                }
                if !LINKS {
                    return;
                }
                // With the key of its channel, if that isn't #Public
                for c in self.channels.iter_mut().filter(|c| c.0 == x) {
                    c.0 = 0;
                }
                if let (Some(key), Some(c)) = (b.get(2..).and_then(|k| k.first_chunk::<16>()), self.channels.iter_mut().find(|c| c.0 == 0)) {
                    *c = (x, *key);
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
            // What is known about a locked message now
            b'H' if LINKS => {
                let (id, room) = (u32at(b, 0), byte(b, 4));
                let all = self.messages.get_mut(..self.message_count as usize).unwrap_or(&mut []);
                if let Some(m) = all.binary_search_by_key(&id, |m| m.id).ok().and_then(|at| all.get_mut(at)).filter(|m| is_locked(m.room) && is_locked(room)) {
                    m.room = room;
                }
            }
            // Deleted from a channel: its date and fingerprint. The one deleted first makes room
            b'Z' if LINKS => {
                let one = (u32at(b, 0), u32at(b, 4));
                if !self.deleted.contains(&one) {
                    if let Some(d) = self.deleted.get_mut(self.deleted_next as usize % DELETED) {
                        *d = one;
                    }
                    self.deleted_next = ((self.deleted_next as usize + 1) % DELETED) as u8;
                }
            }
            b'P' | b'X' | b'N' => {
                let id = u32at(b, 0);
                self.last_id = self.last_id.max(id);
                if kind == b'P' {
                    let writing = core::mem::take(&mut self.writing).checked_sub(1);
                    let radio = writing.filter(|_| LINKS).and_then(|n| self.written.get(n as usize)).map_or(NOBODY, |w| w.0);
                    // If the power failed before this one was written, the next one is another
                    let theirs = self.main(radio) == byte(b, 5);
                    if let Some(w) = writing.and_then(|n| self.written.get_mut(n as usize)).filter(|_| theirs) {
                        w.2 = id;
                    }
                    self.place(Message { id, at, room: byte(b, 4), from: byte(b, 5), to: byte(b, 6), len: b.len() as u8 });
                    // On a channel, everybody's clock says something else
                    if byte(b, 5) != HEARD {
                        self.later(u32at(b, 7));
                    }
                } else if kind == b'X' {
                    self.drop_message(id);
                }
            }
            _ => {}
        }
    }

    /// A place only gets somebody new when nothing refers to it. But after a restart, a
    /// few posts may be back that had to make room before.
    fn disown(&mut self, u: u8) {
        for m in self.messages.iter_mut().take(self.message_count as usize).filter(|m| m.from == u || (is_letter(m.room) && m.to == u)) {
            m.from = NOBODY;
        }
    }

    /// All radios of this account are what it is, also if it is gone or banned.
    fn follow(&mut self, account: u8) {
        let Some(&a) = self.users.get(account as usize).filter(|_| LINKS) else { return };
        if a.kept() == BANNED {
            self.void_codes(account);
        }
        for u in self.users.iter_mut().take(self.user_count as usize).filter(|u| u.of == account.saturating_add(1)) {
            // Which app somebody has is different for each radio
            u.flags = (a.flags & !APP) | (u.flags & APP);
            if a.is(GONE) {
                (u.level, u.was, u.of) = (BANNED, BANNED, 0);
            } else if u.level == SYSOP && a.kept() != BANNED {
                u.was = a.kept();
            } else {
                u.level = a.kept();
            }
        }
    }

    /// Whoever lost their rights may have asked for a code just before.
    fn void_codes(&mut self, account: u8) {
        for c in self.codes.iter_mut().filter(|c| c.0 == account.saturating_add(1)) {
            *c = (0, 0, 0, 0);
        }
    }

    /// The highest level of all radios of an account: the sysop may have given the
    /// password on any of them.
    fn rank(&self, account: u8) -> u8 {
        self.radios(account).filter_map(|i| self.users.get(i as usize)).map(|x| x.level).max().unwrap_or(BANNED)
    }

    /// Whose radio this is.
    fn main(&self, u: u8) -> u8 {
        self.users.get(u as usize).filter(|_| LINKS).map_or(u, |x| x.of.checked_sub(1).unwrap_or(u))
    }

    /// All radios of an account, itself first.
    fn radios(&self, account: u8) -> impl Iterator<Item = u8> + '_ {
        let all = self.users.iter().take(self.user_count as usize).zip(0u8..);
        core::iter::once(account).chain(all.filter(move |(u, _)| u.of == account.saturating_add(1)).map(|(_, i)| i))
    }

    /// All messages, the oldest first.
    fn all(&self) -> impl DoubleEndedIterator<Item = &Message> {
        self.after(0)
    }

    /// Those with a higher number.
    fn after(&self, id: u32) -> impl DoubleEndedIterator<Item = &Message> {
        let all = self.messages.get(..self.message_count as usize).unwrap_or(&[]);
        let from = if id == 0 { 0 } else { all.partition_point(|m| m.id <= id) };
        all.get(from..).unwrap_or(&[]).iter().filter(|m| m.from != NOBODY)
    }

    /// The message with this number, if it is still there.
    fn numbered(&self, id: u32) -> Option<&Message> {
        let all = self.messages.get(..self.message_count as usize)?;
        let at = all.binary_search_by_key(&id, |m| m.id).ok()?;
        all.get(at).filter(|m| m.from != NOBODY)
    }

    fn drop_message(&mut self, id: u32) {
        let all = self.messages.get_mut(..self.message_count as usize).unwrap_or(&mut []);
        if let Some(m) = all.binary_search_by_key(&id, |m| m.id).ok().and_then(|at| all.get_mut(at)) {
            if m.from == HEARD {
                self.days_from = 0;
            }
            m.from = NOBODY;
        }
    }

    /// Add a message to the list, nearly always at the end.
    fn place(&mut self, m: Message) {
        if m.id == 0 {
            return;
        }
        let newest = if m.room == MAIL { self.mailed.get_mut(m.to as usize) } else { self.newest.get_mut(m.room as usize) };
        if let Some(n) = newest.filter(|_| m.from != HEARD) {
            *n = m.id.max(*n);
        }
        // First of all, because `compact` goes through the list while it saves the same
        // messages again. Nothing may move then
        let all = self.messages.get_mut(..self.message_count as usize).unwrap_or(&mut []);
        if let Some(same) = all.binary_search_by_key(&m.id, |x| x.id).ok().and_then(|at| all.get_mut(at)) {
            *same = m;
            return;
        }
        if self.message_count as usize >= MESSAGES {
            self.make_room();
        }
        let count = self.message_count as usize;
        let at = self.messages.get(..count).map_or(0, |all| all.partition_point(|x| x.id < m.id));
        let mut next = m;
        for x in self.messages.get_mut(at..=count).unwrap_or(&mut []) {
            core::mem::swap(x, &mut next);
        }
        self.message_count = (count + 1).min(MESSAGES) as u16;
    }

    /// Forget the deleted messages and some of the oldest posts, or of the log if that
    /// has more than its share. Several at once, because the others have to move up.
    /// Private ones stay: there are never that many.
    fn make_room(&mut self) {
        let log = self.all().filter(|m| self.passes(m)).count() > MESSAGES / LOG_SHARE;
        if log {
            self.days_from = 0;
        }
        // What is deleted already may be enough
        let gone = self.messages.iter().take(self.message_count as usize).filter(|m| LINKS && m.from == NOBODY).count();
        let mut posts = (MESSAGES / 64).saturating_sub(gone);
        let mut count = 0;
        for i in 0..self.message_count as usize {
            let Some(m) = self.messages.get(i).copied() else { break };
            if m.from == NOBODY {
                continue;
            }
            if posts > 0 && !is_letter(m.room) && self.passes(&m) == log {
                posts -= 1;
                continue;
            }
            if let Some(x) = self.messages.get_mut(count) {
                *x = m;
            }
            count += 1;
        }
        // Only a strange log has nothing but private ones
        count = count.min(MESSAGES - 1);
        for x in self.messages.iter_mut().skip(count) {
            *x = Message { id: 0, at: 0, room: 0, from: 0, to: 0, len: 0 };
        }
        self.message_count = count as u16;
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
    /// So do posts that are too old, and the oldest ones if the result would be larger
    /// than `most`. Private messages always stay. If this fails, start again from the
    /// old one.
    pub fn compact(&mut self, old: &mut impl Disk, new: &mut impl Disk, most: u32) -> bool {
        self.log_end = 0;
        // First the time, because new accounts count as used now
        let mut ok = self.save(new, b'T', &[&self.quarter.to_le_bytes(), &self.date.to_le_bytes()]);
        for i in 0..self.user_count {
            // Saving an account starts it from zero, so this comes first
            let Some(u) = self.users.get(i as usize).copied() else { break };
            let marks = self.marks.get(i as usize).copied().unwrap_or([0; ROOMS]);
            // Whoever left leaves only their number, once nothing here is from them. Of a radio
            // that was removed the key stays, or a recording of it would work again
            if LINKS && u.is(LEAVES) && self.unused(i, false) {
                ok &= self.save(new, b'U', &[&[i, BANNED], &[0; 32]]) && self.save(new, b'F', &[&[i, GONE]]);
                continue;
            }
            if LINKS && u.of > 0 {
                ok &= self.save(new, b'A', &[&[i, u.of - 1], &u.key, &[0; 8]]);
            } else {
                ok &= self.save(new, b'U', &[&[i, u.level], &u.key, &u.name]);
            }
            if u.flags != 0 && (u.of == 0 || u.is(APP)) {
                ok &= self.save(new, b'F', &[&[i, u.flags]]);
            }
            if u.used != self.quarter {
                ok &= self.save(new, b'D', &[&[i], &u.used.to_le_bytes()]);
            }
            if u.sent > 0 || u.wrote > 0 {
                ok &= self.save(new, b'W', &[&[i], &u.sent.to_le_bytes(), &u.wrote.to_le_bytes()]);
            }
            if let Some(x) = self.users.get_mut(i as usize) {
                *x = User { noted: u.used, ..u };
            }
            for (r, mark) in (0..).zip(marks) {
                if mark > 0 {
                    ok &= self.save(new, b'M', &[&[i, r], &mark.to_le_bytes()]);
                }
            }
        }
        for i in 0..self.user_count {
            // Comes after all radios of the account
            let Some(radio) = self.users.get(i as usize).filter(|_| LINKS).and_then(|u| u.last.checked_sub(1)) else { continue };
            if self.main(radio) == i {
                let used = self.users.get(radio as usize).map_or(0, |u| u.used);
                ok &= self.save(new, b'D', &[&[radio], &used.to_le_bytes(), &[1]]);
            }
        }
        // What apps wrote, the oldest first, in case one of them asks again
        for n in (0..sync::WRITTEN).filter(|_| LINKS) {
            let at = (self.written_next as usize + n) % sync::WRITTEN;
            let Some(&(radio, own, id)) = self.written.get(at).filter(|w| w.2 > 0) else { continue };
            let Some((sent, wrote)) = self.users.get(radio as usize).map(|u| (u.sent, u.wrote)) else { continue };
            ok &= self.save(new, b'W', &[&[radio], &sent.to_le_bytes(), &wrote.to_le_bytes(), &own.to_le_bytes(), &id.to_le_bytes()]);
        }
        for i in 2..ROOMS as u8 {
            let Some(name) = self.rooms.get(i as usize).copied() else { break };
            // A channel that nobody listens to any more goes with its last message
            let over = LINKS && self.logs.get(i as usize) == Some(&LOG_OFF) && !self.all().any(|m| m.room == i);
            if byte(&name, 0) != 0 && !over {
                if self.is_closed(i) || self.is_log(i) {
                    let log = self.logs.get(i as usize).copied().unwrap_or(0);
                    let kind = if log > 0 { log | if self.is_closed(i) { LOG_PRIVATE } else { 0 } } else { 1 };
                    let key = self.key_of(i).filter(|_| LINKS);
                    ok &= self.save(new, b'K', &[&[i, kind], key.as_ref().map_or(&[], |k| k)]);
                }
                ok &= self.save(new, b'R', &[&[i], &name]);
            }
        }
        // Numbers are never used twice, even if the newest message was deleted
        ok &= self.save(new, b'N', &[&self.last_id.to_le_bytes()]);
        let mail: u32 = self.all().filter(|m| is_letter(m.room)).map(|m| m.len as u32 + 5).sum();
        let mut left = most.saturating_sub(self.log_end.saturating_add(mail));
        let mut log_left = most / LOG_SHARE as u32;
        let (mut newer, mut sure) = (self.date, true);
        for i in (0..self.message_count as usize).rev() {
            let Some(m) = self.messages.get(i).copied().filter(|m| m.from != NOBODY) else { continue };
            let mut head = [0u8; 14];
            old.read(m.at, &mut head);
            let date = u32at(&head, 10);
            let size = m.len as u32 + 5;
            if self.passes(&m) {
                let old = sure && self.date.saturating_sub(date) > LOG_KEPT;
                if size > left.min(log_left) {
                    log_left = 0;
                }
                if old || log_left == 0 {
                    self.drop_message(m.id);
                } else {
                    (left, log_left) = (left - size, log_left - size);
                }
                continue;
            } else if LINKS && m.from == HEARD {
                // The dates on a channel come from everybody's radios, so they say nothing
                // about the messages before
                if size > left || (sure && self.date.saturating_sub(date) > KEPT) {
                    self.drop_message(m.id);
                } else {
                    left -= size;
                }
                continue;
            }
            sure &= newer.saturating_sub(date) < JUMP;
            newer = date;
            if is_letter(m.room) {
                let most = if m.room & ON_RADIO > 0 { WAITS_ON_RADIO } else { WAITS };
                if is_locked(m.room) && sure && self.date.saturating_sub(date) > most {
                    self.drop_message(m.id);
                }
                continue;
            }
            if size > left || (sure && self.date.saturating_sub(date) > KEPT) {
                // Everything before this one goes too
                left = 0;
                self.drop_message(m.id);
            } else {
                left -= size;
            }
        }
        // The one deleted first comes first. They are all there already, so saving them
        // doesn't change the list
        for i in (0..DELETED).filter(|_| LINKS) {
            let at = (self.deleted_next as usize + i) % DELETED;
            let Some((date, print)) = self.deleted.get(at).copied().filter(|d| *d != (0, 0)) else { continue };
            ok &= self.save(new, b'Z', &[&date.to_le_bytes(), &print.to_le_bytes()]);
        }
        for i in 0..self.message_count as usize {
            let Some(m) = self.messages.get(i).copied().filter(|m| m.from != NOBODY) else { continue };
            let mut rec = [0u8; 260];
            old.read(m.at, rec.get_mut(..m.len as usize + 3).unwrap_or(&mut []));
            let len = byte(&rec, 1) as usize;
            if let Some(room) = rec.get_mut(7).filter(|_| is_locked(m.room)) {
                *room = on_chip(m.room);
            }
            ok &= self.save(new, b'P', &[rec.get(3..).and_then(|b| b.get(..len)).unwrap_or(&[])]);
            // Saving it also sets it as it is on the chip
            if is_locked(m.room) {
                self.mark(m.id, UNTRIED | TURN, false);
                self.mark(m.id, m.room & (UNTRIED | TURN), true);
            }
        }
        ok
    }

    pub fn log_size(&self) -> u32 {
        self.log_end
    }

    /// Call this after `boot` with the `most` that `compact` will get. Private messages
    /// may take up two fifths of it.
    pub fn set_space(&mut self, most: u32) {
        self.space = most;
    }

    /// Why there is no space for a private message, if so. Nothing is dropped to make
    /// some, so whoever writes has to know.
    fn mail_full(&self, from: u8, to: u8) -> Option<&'static [u8]> {
        let from = self.main(from);
        let mail = || self.all().filter(|m| is_mail(m.room));
        let bytes: u32 = mail().map(|m| m.len as u32 + 5).sum();
        // Nobody can fill the whole board alone
        let most = if self.hall() && !self.trusted(from) { GUEST_MAILS } else { MAILS / 2 };
        if mail().filter(|m| m.from == from).count() >= most {
            Some(b"Not sent: too many private messages from you are still here. To delete the last one: D")
        } else if self.mails_to(to) >= MAILBOX || mail().count() >= MAILS || (self.space > 0 && bytes > self.space / 5 * 2) {
            Some(b"Not sent: mailbox full.")
        } else {
            None
        }
    }

    fn mails_to(&self, u: u8) -> usize {
        self.all().filter(|m| is_mail(m.room) && m.to == u).count()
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
            self.reply(&to, text, ANSWER);
        }
    }

    // Bytes from the radio

    /// Feed received bytes. Commands for the radio are added to `out`.
    pub fn receive(&mut self, data: &[u8], now: Now, disk: &mut impl Disk, out: &mut Buf<512>, r: &mut Answer) {
        let now = self.dated(now);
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
                        // Not take(), which needs the space of two on the stack
                        let mut f = Buf::new();
                        core::mem::swap(&mut f, &mut self.frame);
                        self.handle(f.get(), now, disk, r);
                        self.pump(now, disk, out);
                    }
                }
            }
        }
    }

    /// Do whatever is due. Returns how many milliseconds nothing else will be.
    /// `quiet` means the last wait ended without data: a half frame is dropped.
    pub fn tick(&mut self, now: Now, quiet: bool, disk: &mut impl Disk, out: &mut Buf<512>) -> u32 {
        let now = self.dated(now);
        if quiet {
            self.state = 0;
        }
        let (most, refill) = if self.hall() { (HALL_AIR_MAX, HALL_AIR_REFILL) } else { (AIR_MAX, AIR_REFILL) };
        let gained = now.ms.saturating_sub(self.air_at) / refill;
        self.air = self.air.saturating_add(gained as u32).min(most);
        self.air_at += gained * refill;
        let minute = (now.ms / 60_000) as u32;
        if minute != self.minute {
            // Nobody waits longer than that, so after a long sleep all of them are due
            let passed = minute.wrapping_sub(self.minute);
            let slept = passed > RETRY_LATER;
            self.minute = minute;
            for q in self.quiet.iter_mut().filter(|_| LINKS) {
                *q = *q & RETURNED | ((*q & !RETURNED) as u32 + passed.min(127)).min(127) as u8;
            }
            self.calls = [0; USERS + 1];
            self.asked = [0; USERS];
            if minute.is_multiple_of(60) {
                self.welcomes = 0;
            }
            // Time to try somebody again who wasn't there
            let due = |r: &u16| *r > 0 && (slept || (minute as u16).wrapping_sub(*r) < 0x8000);
            for r in self.retry.iter_mut().flatten().filter(|r| due(r)) {
                *r = 0;
                self.fresh = true;
            }
            // Or something that the radio here didn't take, or the chip didn't give, see `hand_on`
            self.fresh |= LINKS && (self.refused > 0 || self.unread);
        }
        if now.ms.saturating_sub(self.quarter_at) >= QUARTER {
            self.quarter_at = now.ms;
            self.tend(now, disk);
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
                self.missed(disk);
            }
            self.busy = 0;
        }
        if LINKS && !self.settled {
            self.clear_out(disk, STEP);
        }
        self.pump(now, disk, out);
        if LINKS && !self.settled {
            STEP_WAIT
        } else if self.state != 0 {
            1_000
        } else if self.busy != 0 || self.in_air {
            (self.due.saturating_sub(now.ms) as u32).clamp(1, 60_000)
        } else if self.waiting > 0 || self.fresh {
            if self.hold > now.ms { (self.hold - now.ms) as u32 } else { 5_000 }
        } else {
            60_000
        }
    }

    /// It is at least this late now.
    fn later(&mut self, date: u32) {
        if date > self.date {
            (self.date, self.date_at) = (date, None);
        }
    }

    /// Whether people log in to the radio itself, as to a room.
    fn hall(&self) -> bool {
        cfg!(not(feature = "contact")) && self.hall
    }

    /// Some radios forget the time without power. What is in the log was written
    /// before now, so it can't be earlier than that.
    fn dated(&mut self, now: Now) -> Now {
        let at = *self.date_at.get_or_insert(now.ms);
        let known = self.date.saturating_add((now.ms.saturating_sub(at) / 1000) as u32);
        Now { unix: now.unix.max(known), ..now }
    }

    /// Four times a day: accounts that nobody uses are warned, and then go.
    /// Without guests there is nothing to do, and nothing is written.
    fn tend(&mut self, now: Now, disk: &mut impl Disk) {
        let guest = |u: &User| u.level > BANNED && !u.stays() && u.of == 0;
        if !self.hall() || !self.users.iter().take(self.user_count as usize).any(guest) {
            return;
        }
        let quarter = self.quarter.wrapping_add(1);
        // If the time can't be kept, nobody goes either
        if !self.save(disk, b'T', &[&quarter.to_le_bytes(), &now.unix.to_le_bytes()]) {
            return;
        }
        for i in 0..self.user_count {
            let Some(u) = self.users.get(i as usize).copied().filter(guest) else { continue };
            if u.used.wrapping_sub(u.noted) as i16 >= 4 {
                self.save(disk, b'D', &[&[i], &u.used.to_le_bytes()]);
            }
            let unused = quarter.wrapping_sub(u.used);
            if unused >= if u.level == WAITING { UNWANTED } else { UNUSED } {
                self.forget(i, disk);
            } else if u.level == WAITING || unused < WARNING {
                if u.is(WARNED) {
                    self.save(disk, b'F', &[&[i, u.flags & !WARNED]]);
                }
            } else if !u.is(WARNED) && self.waiting as usize + 4 <= QUEUE {
                self.save(disk, b'F', &[&[i, u.flags | WARNED]]);
                let mut r = Buf::<PART>::new();
                r.put(b"Nobody used this account for a long time. In ");
                r.num((UNUSED - unused).div_ceil(4) as u32);
                r.put(b" days it goes. To keep it, just log in.");
                self.reply(&u.key, r.get(), About { user: i, ..ANSWER });
            }
        }
    }

    /// Delete an account, and the mail in it. What they posted stays, so their
    /// place is only free once the last of that is gone.
    fn forget(&mut self, u: u8, disk: &mut impl Disk) {
        self.settle(u, disk);
        if !self.save(disk, b'F', &[&[u, GONE]]) {
            return;
        }
        for i in 0..MESSAGES {
            if let Some(m) = self.messages.get(i).copied().filter(|m| m.id > 0 && is_letter(m.room) && m.to == u && m.from != NOBODY) {
                self.erase(&m, disk);
            }
        }
    }

    /// Delete an account with everything in it: the mail, and all posts in rooms. What
    /// others got from them as private messages is theirs.
    fn leave(&mut self, account: u8, disk: &mut impl Disk) -> bool {
        self.settle(account, disk);
        self.settled = false;
        self.save(disk, b'F', &[&[account, GONE | LEAVES]])
    }

    /// The next few messages of whoever is leaving. There can be thousands, and the radio
    /// has other things to do. Goes on after a restart.
    fn clear_out(&mut self, disk: &mut impl Disk, most: usize) {
        for _ in 0..most {
            let leaves = |u: u8| self.users.get(u as usize).is_some_and(|x| x.is(LEAVES));
            let Some(m) = self.all().find(|m| (is_letter(m.room) && leaves(m.to)) || (m.room != MAIL && leaves(m.from))).copied() else {
                self.settled = true;
                return;
            };
            if !self.erase(&m, disk) {
                return;
            }
        }
    }

    /// Tell those in charge that somebody wants to join: as mail, so it reaches
    /// them also if they are away right now.
    fn request(&mut self, u: u8, now: Now, disk: &mut impl Disk) {
        let posted = self.posted;
        for i in 0..self.user_count {
            if self.in_charge(i) {
                self.keep(u, MAIL, i, REQUEST, now, disk);
            }
        }
        self.posted = posted;   // nobody wrote that
    }

    fn in_charge(&self, i: u8) -> bool {
        self.users.get(i as usize).is_some_and(|x| x.level >= ADMIN && !x.clash && !x.is(GONE) && x.of == 0)
    }

    /// Somebody decided, or nobody did for a week. Nobody else has to hear about it
    /// now. What they wrote themselves stays: they may have had an account before.
    fn settle(&mut self, u: u8, disk: &mut impl Disk) {
        if self.users.get(u as usize).is_none_or(|x| x.level != WAITING) {
            return;
        }
        for i in 0..MESSAGES {
            if let Some(m) = self.messages.get(i).copied().filter(|m| m.id > 0 && m.room == MAIL && m.from == u) {
                let mut rec = [0u8; 14 + REQUEST.len()];
                disk.read(m.at, &mut rec);
                if byte(&rec, 1) as usize == 11 + REQUEST.len() && rec.ends_with(REQUEST) {
                    self.erase(&m, disk);
                }
            }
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

    fn pump(&mut self, now: Now, disk: &mut impl Disk, out: &mut Buf<512>) {
        if self.busy != 0 {
            return;
        }
        if core::mem::take(&mut self.arrivals) {
            self.hold = now.ms + AFTER_LOGIN;
        }
        let ready = now.ms >= self.hold;
        if ready && self.fresh && self.waiting == 0 && self.hall() {
            self.hand_out(disk);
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
                let Some(q) = first.filter(|_| ready && self.waiting > 0 && !self.in_air) else { return };
                if is_locked(q.room) && q.at == 0 {
                    let (id, tries, mut key) = (q.read, self.tries, [0u8; 6]);
                    copy(&mut key, &q.to);
                    // The app may have it by now
                    let Some(m) = self.numbered(id).copied().filter(|m| is_locked(m.room) && m.room & ON_RADIO == 0) else {
                        self.next();
                        return;
                    };
                    let cost = airtime((m.len as usize).saturating_sub(LOCKED + 1 + RECEIPTS + 10), self.sf, self.bw);
                    if cost <= self.air {
                        self.air -= cost;
                        if tries == 0 {
                            self.both = LINKS && self.both_ways(q.user, id);
                        }
                        // First the way that the radio knows, then the one that this packet came. Later
                        // one of them by chance: in turn, each packet might only ever get the same one
                        let turn = if !LINKS || self.both { tries } else { self.chance(id) as u8 } & 1;
                        self.command(SEND, &[&[2, AS_IT_IS, turn], &id.to_le_bytes(), &key], now, out);
                    }
                    return;
                }
                // Where people log in, each message says who wrote it
                let cost = airtime(q.text.n + if self.hall() { 4 } else { 0 }, self.sf, self.bw);
                // How to add somebody never takes the airtime for answers. Another time then
                if is_locked(q.room) && self.air < HALL_AIR_MAX / 6 + cost {
                    while self.next() {}
                    return;
                }
                if cost > self.air {
                    return;
                }
                // And only if there is still a reason for it
                if is_locked(q.room) && self.stranger(q.user, q.read, disk).is_none_or(|s| s.1 != q.at) {
                    while self.next() {}
                    return;
                }
                if self.tries == 0 {
                    self.both = LINKS && self.both_ways(q.user, 0);
                    self.sent_at = now.unix.max(self.sent_at.wrapping_add(1));
                    self.acks = [0; 4];
                }
                let mut msg = Buf::<176>::new();
                let author = self.users.get(q.from as usize).filter(|_| q.from != NOBODY).and_then(|u| u.key.get(..4));
                msg.put(&[2, if author.is_some() { SIGNED } else { 0 }, self.tries]);
                msg.put(&if author.is_some() { q.at } else { self.sent_at }.to_le_bytes());
                msg.put(q.to.get(..6).unwrap_or(&[]));
                msg.put(author.unwrap_or(&[]));
                msg.put(q.text.get());
                self.air -= cost;
                self.command(SEND, &[msg.get()], now, out);
            }
        }
    }

    /// No receipt for the message in the air.
    fn missed(&mut self, disk: &mut impl Disk) {
        self.in_air = false;
        if self.waiting == 0 {
            return;
        }
        self.tries += 1;
        let Some(&Out { report, user, room, read, from, at, .. }) = self.queue.get(self.head as usize) else { return };
        let mut failed = self.failures(user, is_locked(room));
        let again = is_locked(room) && failed >= BACK && self.again;
        // The same packet once more only helps on another way
        let most = if again || failed > 0 && !(is_locked(room) && self.both) { 1 } else if report || self.flooded || is_locked(room) { 2 } else { 4 };
        if self.tries >= most {
            let went = self.went;
            // Skip the rest of this reply too, so nothing counts as read
            while self.next() {}
            if is_locked(room) && at > 0 {
                // How to add somebody. That isn't the message itself, and doesn't change when the next
                // one goes out
                return;
            }
            if is_locked(room) {
                let vain = self.is_vain(read);
                if !went {
                    // The radio here didn't take it, so that says nothing about the other one. The
                    // next one, for whomever, is in a minute, then in two, and so on up to an hour
                    let account = self.main(user);
                    if !self.kept.has(account) {
                        // The first time it keeps its place
                        self.kept.set(account, true);
                        self.mark(read, TURN, true);
                        let again = self.favoured && !self.wanted.contains(&read);
                        if let Some(w) = self.wanted.iter_mut().find(|w| **w == 0).filter(|_| again) {
                            *w = read;
                        }
                    } else {
                        // Maybe the radio just doesn't like this one, so now all others get their turn
                        self.any_order.set(account, true);
                    }
                    self.refused = self.refused.saturating_add(1);
                    self.refused_at = self.minute;
                    return;
                }
                if again {
                    // The radio came or its app asked for it since then, so that wasn't in vain
                    self.wait(user, true, BACK, 0);
                    self.fresh = true;
                    return;
                }
                if failed >= BACK && self.quiet.get(user as usize).is_some_and(|q| (*q & !RETURNED) as u32 > HERE) {
                    // It was there, but that's long ago
                    self.new_chance(&[user], disk);
                    failed = SOON - 1;
                }
                let there = failed >= BACK;
                if there {
                    self.mark(read, UNTRIED, false);
                }
                // Tell them how to add the sender, if an app says that this is real: the first time that
                // it was in vain, and otherwise now and then, by chance: in turn, it might always be
                // the same one
                let chance = self.one_in_eight(read);
                if (failed == 2 || (there && !vain) || (failed > 2 && chance)) && room & (ASKED_FOR | UNSURE) == ASKED_FOR {
                    self.introduce(user, read, disk);
                }
                let any = if there { self.all_for(user, disk).unwrap_or(0) } else { 0 };
                let next = if !there { (failed + 1).min(BACK - 1) } else if any & UNTRIED == 0 { STUCK } else { (failed + 1).min(STUCK) };
                let soon = if there { next < STUCK } else { failed < SOON && self.is_here(user) };
                // Rubbish doesn't slow down what is real
                let hourly = if there { any & ASKED_FOR > 0 } else { next < BACK - 1 };
                self.wait(user, true, next, if soon { 1 } else if hourly { RETRY } else { RETRY_LATER });
                return;
            }
            let minutes = if failed < RETRIES { RETRY } else { RETRY_LATER };
            if went {
                self.silent(user, failed + 1, minutes, disk);
            } else {
                self.away(user, failed + 1, minutes);
            }
            if from != NOBODY {
                self.save_mark(user, room, disk);
            }
        } else if self.tries == 3 {
            self.todo |= RESET;
        }
    }

    fn delivered(&mut self, disk: &mut impl Disk) {
        let Some(&Out { user, room, read, from, at, more, .. }) = self.queue.get(self.head as usize) else { return };
        self.next();
        let hint = is_locked(room) && at > 0;
        if hint {
            // First the words, then the link
            let half = self.introduced.iter().position(|i| *i == at & !1);
            let place = half.unwrap_or(self.introduced_next as usize % INTRODUCED);
            if let Some(i) = self.introduced.get_mut(place) {
                *i = if more { at & !1 } else { at };
            }
            self.introduced_next = self.introduced_next.wrapping_add(half.is_none() as u8);
        }
        self.fresh |= self.failed.get(user as usize).is_some_and(|f| *f > 0);
        // Nobody knows for how long it was away. If it wasn't, the next one is in vain again. Not
        // more than once a minute, whatever it confirms
        let (first, _) = self.sign(user, true);
        if first && self.one_in_eight(user as u32) {
            self.once_more(user);
        }
        self.lives(user, first, disk);
        if read == 0 || hint {
            return;
        }
        if is_locked(room) {
            let vain = self.is_vain(read);
            self.on_radio(read, true, disk);
            if vain {
                // So it wasn't there after all, or knows the sender now
                self.back(user, disk);
            } else {
                match self.all_for(user, disk) {
                    None => self.wait(user, true, 0, 0),
                    Some(any) if any & UNTRIED > 0 || self.one_in_eight(read) => self.wait(user, true, BACK, 0),
                    Some(any) => self.wait(user, true, STUCK, if any & ASKED_FOR > 0 { RETRY } else { RETRY_LATER }),
                }
            }
            return;
        }
        if let Some(m) = self.marks.get_mut(user as usize).and_then(|m| m.get_mut(room as usize)) {
            *m = read.max(*m);
        }
        // While more of the same follows, one record at the end will do. Without
        // it, after a power cut, the last few would come twice
        let next = self.next_for(user, room == MAIL).filter(|_| from != NOBODY);
        if next.is_none_or(|m| m.room != room) {
            self.save_mark(user, room, disk);
        }
        let had = self.helping.get(user as usize).is_none_or(|n| *n == 0);
        if from != NOBODY && had && self.is_here(user) && !self.urgent(user, room) && self.behind(user) {
            let others = (0..ROOMS as u8).filter(|r| !self.urgent(user, *r));
            let left = others.map(|r| self.unread(user, r).count() as u32).sum();
            let mut r = Buf::<PART>::new();
            r.num(left);
            r.put(b" more waiting. To get them, log in again.");
            let to = self.users.get(user as usize).map_or([0; 32], |u| u.key);
            self.reply(&to, r.get(), About { user, ..ANSWER });
        }
    }

    fn save_mark(&mut self, user: u8, room: u8, disk: &mut impl Disk) {
        let mark = self.marks.get(user as usize).and_then(|m| m.get(room as usize)).copied().unwrap_or(0);
        if mark > 0 {
            self.save(disk, b'M', &[&[user, room], &mark.to_le_bytes()]);
        }
    }

    // Where people log in, posts come to them, one by one. To guests only while
    // they are here. To users always, if it is mail or in a private room.

    fn is_here(&self, u: u8) -> bool {
        self.here.get(u as usize).is_some_and(|until| *until > self.minute)
    }

    /// A sign of life from a member.
    fn arrive(&mut self, u: u8, disk: &mut impl Disk) {
        let quarter = self.quarter;
        let hall = self.hall();
        match self.users.get_mut(u as usize) {
            Some(x) if hall && x.level >= MEMBER && !x.clash => x.used = quarter,
            _ => return,
        }
        let account = self.main(u);
        if let Some(x) = self.users.get_mut(account as usize) {
            x.used = quarter;
        }
        if let (Some(h), Some(n)) = (self.here.get_mut(u as usize), self.helping.get_mut(u as usize)) {
            (*h, *n) = (self.minute + HERE + 1, HELPING);
        }
        let (first, back) = self.sign(u, false);
        if back && self.failures(u, true) >= BACK {
            self.back(u, disk);
        }
        self.lives(u, first, disk);
        self.fresh = true;
    }

    /// A sign of life. Whether it's the first one in this minute, and whether the radio comes back
    /// after a silence. For a receipt that is only noted, until there is another sign: every message
    /// has one, so it might be there all the time.
    fn sign(&mut self, u: u8, receipt: bool) -> (bool, bool) {
        let Some(q) = self.quiet.get_mut(u as usize).filter(|_| LINKS) else { return (false, false) };
        let (first, back) = (*q & !RETURNED > 0, *q >= SILENCE);
        *q = if receipt && back { RETURNED } else { 0 };
        (first, back)
    }

    /// A sign of life, maybe the first one in this minute, so nothing has to wait for them any more.
    /// Only what is locked does, if that was in vain already.
    fn lives(&mut self, u: u8, first: bool, disk: &mut impl Disk) {
        self.wait(u, false, 0, 0);
        match self.failures(u, true) {
            _ if !LINKS => {}
            0 => self.wait(u, true, 0, 0),
            1..BACK => self.back(u, disk),
            // Something came for it since then
            _ if first && self.one_in_eight(u as u32) && self.any_for(u, UNTRIED, disk) => self.once_more(u),
            _ => {}
        }
    }

    /// The radio wasn't there, and now it is, so everything locked gets another chance.
    fn back(&mut self, u: u8, disk: &mut impl Disk) {
        self.new_chance(&[u], disk);
        if let Some(q) = self.quiet.get_mut(u as usize) {
            *q &= !RETURNED;
        }
        if let Some(q) = self.queue.get(self.head as usize).filter(|q| q.user == u) {
            self.start_over(q.read);
        }
        self.wait(u, true, BACK, 0);
        self.fresh = true;
    }

    /// Nothing was in vain for these radios, because they come or go. Whose turn it is stays. All in
    /// one pass, because each message has to be read.
    fn new_chance(&mut self, radios: &[u8], disk: &mut impl Disk) {
        for i in 0..self.message_count as usize {
            let Some(m) = self.messages.get(i).copied().filter(|m| is_locked(m.room) && m.room & UNTRIED == 0) else { continue };
            let theirs = radios.iter().any(|r| self.main(*r) == m.to);
            // Also if the chip can't be read just now: one try too many is better than none for days
            if theirs && self.radio_of(&m, disk).is_some_and(|r| r == UNREAD || radios.contains(&r)) {
                self.mark(m.id, UNTRIED, true);
            }
        }
    }

    /// There is something new for a radio, or its app asked for something.
    fn once_more(&mut self, u: u8) {
        if self.failures(u, true) == STUCK {
            self.wait(u, true, BACK, 0);
            self.fresh = true;
        }
    }

    /// The app of this radio wants that one, so the radio is there. Unless it's for another radio
    /// of the same account. The first time it goes before all others. If the app asks again, it goes
    /// on in turn: or asking for the same ones again and again would stop the others. Returns the
    /// radio that it is for.
    #[inline(never)]
    fn wants(&mut self, u: u8, m: &Message, disk: &mut impl Disk) -> Option<u8> {
        let radio = self.radio_of(m, disk);
        if m.room & WANTED == 0 {
            // A free place goes to the end, or if there is none, that of the oldest one
            let mut wanted = self.wanted;
            for w in &mut wanted {
                if *w == m.id || !self.numbered(*w).is_some_and(|m| is_locked(m.room) && m.room & ON_RADIO == 0) {
                    *w = 0;
                }
            }
            self.wanted = wanted;
            let free = self.wanted.iter().position(|w| *w == 0).unwrap_or(0);
            if let Some(rest) = self.wanted.get_mut(free..) {
                rest.rotate_left(1);
            }
            if let Some(last) = self.wanted.last_mut() {
                *last = m.id;
            }
        }
        self.mark(m.id, UNTRIED, true);
        self.start_over(m.id);
        match radio {
            None => {}
            // Also if the chip can't be read just now, because most people have one radio
            Some(radio) if radio == u || radio == UNREAD => {
                self.wait(u, true, BACK, 0);
                self.fresh = true;
            }
            Some(radio) => self.once_more(radio),
        }
        radio.filter(|r| *r != UNREAD)
    }

    /// Something changed for this one. If it is on its way just now, `missed` has to know that it
    /// wasn't sent after that, and both ways are good again.
    fn start_over(&mut self, id: u32) {
        let this = self.queue.get(self.head as usize).is_some_and(|q| is_locked(q.room) && q.at == 0 && q.read == id);
        if this && self.waiting > 0 {
            if self.busy == SEND || self.in_air {
                self.again = true;
            } else {
                // It hasn't gone out since then, so this is the turn that it gets
                self.mark(id, TURN, false);
                self.favoured |= self.wanted.contains(&id);
                self.wanted.iter_mut().filter(|w| **w == id).for_each(|w| *w = 0);
                if self.tries > 0 {
                    self.acks.rotate_right(2);   // receipts for the two tries before that still count
                }
                self.tries = 0;
                self.went = false;
            }
        }
    }

    /// The last message took the place of this one, which may be on its way just now.
    fn renumber(&mut self, old: &Message) {
        let new = self.last_id;
        self.wanted.iter_mut().filter(|w| **w == old.id).for_each(|w| *w = new);
        let room = self.numbered(new).map_or(old.room, |m| m.room);
        self.queue.iter_mut().filter(|q| is_locked(q.room) && q.read == old.id).for_each(|q| (q.read, q.room) = (new, room));
        self.mark(new, TURN, old.room & TURN > 0);
    }

    /// Sets or clears `UNTRIED` or `TURN` of a locked message.
    fn mark(&mut self, id: u32, what: u8, on: bool) {
        let all = self.messages.get_mut(..self.message_count as usize).unwrap_or(&mut []);
        if let Some(m) = all.binary_search_by_key(&id, |m| m.id).ok().and_then(|at| all.get_mut(at)).filter(|m| is_locked(m.room)) {
            m.room = m.room & !what | if on { what } else { 0 };
        }
    }

    /// The radio that can open this locked message. Only the packet says that: the account may have
    /// others, or had. `UNREAD` if the chip can't be read just now. By itself, because the stack is
    /// small.
    #[inline(never)]
    fn radio_of(&self, m: &Message, disk: &mut impl Disk) -> Option<u8> {
        let mut raw = Buf::new();
        if m.from == NOBODY {
            return None;
        }
        match self.read_record(m, disk, &mut raw) {
            None => Some(UNREAD),
            Some(date) => date.and_then(|_| self.radio_for(m.to, raw.get())),
        }
    }

    fn is_vain(&self, id: u32) -> bool {
        self.numbered(id).is_some_and(|m| is_locked(m.room) && m.room & UNTRIED == 0)
    }

    /// Whether a locked message waits for this radio, with this in its state. Also if there might be
    /// one, because the chip can't be read just now.
    fn any_for(&self, u: u8, state: u8, disk: &mut impl Disk) -> bool {
        let mut fits = self.all().filter(|m| is_locked(m.room) && m.room & ON_RADIO == 0 && m.room & state == state && m.to == self.main(u));
        fits.any(|m| self.radio_of(m, disk).is_some_and(|r| r == u || r == UNREAD))
    }

    /// The same for all states at once, because of a full mailbox: what any of them has of `UNTRIED`
    /// and `ASKED_FOR`. None if nothing waits.
    fn all_for(&self, u: u8, disk: &mut impl Disk) -> Option<u8> {
        let mut any = None;
        for m in self.all().filter(|m| is_locked(m.room) && m.room & ON_RADIO == 0 && m.to == self.main(u)) {
            let state = m.room & (UNTRIED | ASKED_FOR);
            let new = any.is_none_or(|a| a | state != a);
            if new && self.radio_of(m, disk).is_some_and(|r| r == u || r == UNREAD) {
                any = Some(any.unwrap_or(0) | state);
            }
        }
        any
    }

    /// The first time, and again when they are back, a locked message goes the way that the radio
    /// knows, and then the one that it came. Later one of them.
    fn both_ways(&self, u: u8, id: u32) -> bool {
        let failed = self.failures(u, true);
        failed == 0 || (failed >= BACK && !self.is_vain(id))
    }

    /// By chance, for this minute. The last bit is for the way that a message goes.
    fn one_in_eight(&self, id: u32) -> bool {
        self.chance(id) >> 8 & 7 == 0
    }

    /// Any number, the same for this whole minute. `hash` alone hardly changes from one hour to the
    /// next, and then a message might only get the same way again and again.
    fn chance(&self, id: u32) -> u32 {
        let h = hash(self.seed, &[&id.to_le_bytes(), &self.minute.to_le_bytes()]);
        let h = (h ^ h >> 16).wrapping_mul(0x85EB_CA6B);
        let h = (h ^ h >> 13).wrapping_mul(0xC2B2_AE35);
        h ^ h >> 16
    }

    /// They didn't confirm so many times in a row. The next try is in so many minutes, or now.
    fn wait(&mut self, u: u8, locked: bool, failed: u8, minutes: u32) {
        let (at, shift) = ((self.minute.wrapping_add(minutes) as u16).max(1), 4 * locked as u8);
        if let Some(f) = self.failed.get_mut(u as usize) {
            *f = *f & !(15 << shift) | failed.min(15) << shift;
        }
        if let Some(r) = self.retry.get_mut(u as usize).and_then(|r| r.get_mut(locked as usize)) {
            *r = if minutes > 0 { at } else { 0 };
        }
    }

    fn failures(&self, u: u8, locked: bool) -> u8 {
        self.failed.get(u as usize).map_or(0, |f| f >> (4 * locked as u8) & 15)
    }

    fn waits(&self, u: u8, locked: bool) -> bool {
        self.retry.get(u as usize).and_then(|r| r.get(locked as usize)).is_some_and(|r| *r > 0)
    }

    /// Nothing more until they come back, and to users for so many minutes. How often that was only
    /// counts for those who are tried again.
    fn away(&mut self, u: u8, failed: u8, minutes: u32) {
        if let Some(h) = self.here.get_mut(u as usize) {
            *h = 0;
        }
        let (failed, minutes) = if self.trusted(u) { (failed, minutes) } else { (self.failures(u, false), 0) };
        self.wait(u, false, failed, minutes);
    }

    /// They don't confirm.
    fn silent(&mut self, u: u8, failed: u8, minutes: u32, disk: &mut impl Disk) {
        self.away(u, failed, minutes);
        // So the next sign of life is a reason to try again
        if LINKS && self.failures(u, true) >= BACK {
            self.new_chance(&[u], disk);
            self.wait(u, true, SOON, RETRY);
        }
    }

    /// Whether this goes to them without waiting for a sign of life.
    fn urgent(&self, u: u8, room: u8) -> bool {
        (room == MAIL || self.is_closed(room)) && self.trusted(u)
    }

    /// Whether anything waits that isn't urgent.
    fn behind(&self, u: u8) -> bool {
        self.next_in(u, |r| !self.urgent(u, r)).is_some()
    }

    /// The oldest message that this member may get now, of private ones or of the others.
    fn next_for(&self, u: u8, mail: bool) -> Option<Message> {
        let all = self.is_here(u) && self.helping.get(u as usize).is_some_and(|n| *n > 0);
        self.next_in(u, |r| (r == MAIL) == mail && (all || self.urgent(u, r)))
    }

    /// The oldest message in any of these rooms that this member may see and hasn't.
    fn next_in(&self, u: u8, wanted: impl Fn(u8) -> bool) -> Option<Message> {
        let marks = self.marks.get(u as usize)?;
        let mark = |r: u8| marks.get(r as usize).copied().unwrap_or(0);
        let me = self.main(u);
        let newest = |r: u8| if r == MAIL { self.mailed.get(me as usize) } else { self.newest.get(r as usize) };
        // One bit for each room that may have something
        let some = |r: &u8| newest(*r).is_some_and(|n| *n > mark(*r)) && wanted(*r) && self.may_see(u, *r);
        let (rooms, from) = (0..ROOMS as u8).filter(some).fold((0u32, u32::MAX), |(all, from), r| (all | 1 << r, from.min(mark(r))));
        if rooms == 0 {
            return None;
        }
        let theirs = |m: &Message| m.from != me && m.from != HEARD && (m.room != MAIL || m.to == me);
        self.after(from).find(|m| (m.room as usize) < ROOMS && rooms >> (m.room & 31) & 1 == 1 && m.id > mark(m.room) && theirs(m)).copied()
    }

    /// Queue one more message for somebody, everybody in turn.
    fn hand_out(&mut self, disk: &mut impl Disk) {
        // Answers come first, so some airtime is kept for them
        if self.air < HALL_AIR_MAX / 6 {
            return;
        }
        // Private messages of everybody first: they don't wait behind a busy room
        let count = self.user_count as usize;
        for i in 0..2 * count {
            if i == count && self.hand_on(disk) {
                return;
            }
            let u = (self.turn as usize + i).checked_rem(count).unwrap_or(0) as u8;
            let Some(&User { key, room, level, clash, .. }) = self.users.get(u as usize) else { continue };
            let later = self.waits(u, false);
            // The quickest way to know that nothing came for them
            let mark = self.marks.get(u as usize).and_then(|m| m.get(MAIL as usize)).copied().unwrap_or(0);
            let none = i < count && self.mailed.get(self.main(u) as usize).is_none_or(|n| *n <= mark);
            if later || level < MEMBER || clash || none {
                continue;
            }
            let Some(m) = self.next_for(u, i < count) else { continue };
            let mut rec = [0u8; 260];
            disk.read(m.at, &mut rec);
            let body = rec.get(3..).and_then(|b| b.get(..byte(&rec, 1) as usize)).unwrap_or(&[]);
            let words = body.get(11..).unwrap_or(&[]);
            if u32at(body, 0) != m.id || words.is_empty() {
                // The disk doesn't work right now
                self.away(u, self.failures(u, false), 1);
                continue;
            }
            let mut text = Buf::<260>::new();
            let mut from = m.from;
            if words == REQUEST && self.users.get(from as usize).is_some_and(|x| x.level == WAITING) {
                from = NOBODY;
                text.put(OWN);
                text.put(self.name(m.from));
                text.put(b" ");
                text.put(words);
                text.put(b". To allow it: ADD ");
                text.put(self.name(m.from));
                // Admins can only let guests in
                text.put(if level >= SYSOP { b" guest (or permguest, user, admin). To ban: BAN " } else { b" guest. To ban: BAN " });
                text.put(self.name(m.from));
            } else if m.room == MAIL {
                text.put(b"Private: ");
                text.put(words);
                text.put(b"\nTo answer: M ");
                text.put(self.name(m.from));
                text.put(b" ...");
            } else {
                if m.room != room {
                    text.put(b"[");
                    text.put(self.room_name(m.room));
                    text.put(b"] ");
                }
                text.put(words);
            }
            let urgent = self.urgent(u, m.room);
            if let Some(n) = self.helping.get_mut(u as usize).filter(|_| !urgent) {
                *n = n.saturating_sub(1);
            }
            self.turn = u.wrapping_add(1);
            self.reply(&key, text.get(), About { user: u, room: m.room, read: m.id, report: false, from, at: u32at(body, 7) });
            return;
        }
        self.fresh = false;
    }

    /// The next locked message for a radio that may be there. True if there was one. First what
    /// the app of the recipient wants again, then what an app of a sender asked for, then the
    /// others, and in the end those that were in vain. There may be rubbish that no radio ever
    /// confirms, so they take turns, or the first one would block all the others.
    fn hand_on(&mut self, disk: &mut impl Disk) -> bool {
        let pause = if self.refused == 0 { 0 } else { (1 << (self.refused - 1).min(6)).min(RETRY) };
        if !LINKS || self.user_count == 0 || self.minute.wrapping_sub(self.refused_at) < pause {
            return false;
        }
        // What the app of the recipient just asked for goes first. Of all others, of each kind first
        // those that didn't have their turn yet. And what no app asked for comes first now and then,
        // or it might wait for ever
        let (others, wanted, any_order) = (self.one_in_eight(0), self.wanted, self.any_order);
        let turn = |m: &Message| {
            let had = m.room & TURN == 0;
            let kind = if any_order.has(m.to) { 0 } else if m.room & UNTRIED == 0 { 3 } else if wanted.contains(&m.id) { 0 } else if (m.room & ASKED_FOR > 0) != others { 1 } else { 2 };
            2 * kind + had as u32
        };
        let waits = |m: &Message| m.from != NOBODY && is_locked(m.room) && m.room & ON_RADIO == 0;
        // The accounts with a radio that doesn't have to wait
        let mut free = Accounts([0; 8]);
        for r in (0..self.user_count).filter(|r| self.is_free(*r)) {
            free.set(self.main(r), true);
        }
        // The accounts take turns too: the next one after the last one. All in one pass, because
        // the radio hears nothing in the meantime
        let (mut best, mut unread) = (None::<(u32, Message, u8)>, false);
        for m in self.all().filter(|m| waits(m) && free.has(m.to)) {
            let count = self.user_count as u32;
            let place = (m.to as u32 + 2 * count - 1).saturating_sub(self.handed as u32).checked_rem(count).unwrap_or(0) * 8 + turn(m);
            if best.is_none_or(|b| place < b.0) {
                match self.radio_of(m, disk) {
                    Some(UNREAD) => unread = true,
                    Some(r) if self.is_free(r) => best = Some((place, *m, r)),
                    _ => {}
                }
            }
        }
        self.unread = unread;
        let Some((_, m, u)) = best else {
            self.refused = 0;   // nothing is left that it could take
            return false;
        };
        let Some(key) = self.users.get(u as usize).map(|x| x.key) else { return false };
        // All of this kind for these radios had their turn, so it begins again
        for i in (0..self.message_count as usize).filter(|_| m.room & TURN == 0) {
            let other = self.messages.get(i).copied().filter(|x| waits(x) && x.to == m.to && turn(x) == turn(&m));
            if let Some(x) = other.filter(|x| self.radio_of(x, disk).is_some_and(|r| self.is_free(r))) {
                self.mark(x.id, TURN, true);
            }
        }
        self.mark(m.id, TURN, false);
        self.favoured = wanted.contains(&m.id);
        self.wanted.iter_mut().filter(|w| **w == m.id).for_each(|w| *w = 0);
        self.handed = m.to;
        self.reply(&key, b"?", About { user: u, room: m.room, read: m.id, report: false, from: m.from, at: 0 });
        true
    }

    /// Whether a locked message can go to this radio now.
    fn is_free(&self, r: u8) -> bool {
        !self.waits(r, false) && !self.waits(r, true) && self.is_member(r) && (self.trusted(r) || self.is_here(r))
    }

    /// Whose radio this one may not know, if this message still waits for it, and a number for
    /// these two. Never 0, because that is how it differs from a locked message.
    #[inline(never)]
    fn stranger(&self, u: u8, id: u32, disk: &mut impl Disk) -> Option<(u8, u32)> {
        let m = self.numbered(id).copied().filter(|m| is_locked(m.room) && m.room & ON_RADIO == 0)?;
        let mut raw = Buf::new();
        self.unlocked_record(&m, disk, &mut raw).filter(|_| self.is_member(u) && !self.has_an_app(u))?;
        // Not somebody else whose key begins like that of a radio that isn't here any more
        let author = self.radio_by_hash(byte(parts(raw.get()).2, 1)).filter(|a| m.from == self.main(*a))?;
        let key = |u: u8| self.users.get(u as usize).map(|x| x.key);
        Some((author, hash(self.seed, &[&key(u)?, &key(author)?]) | 1))
    }

    /// A radio doesn't open what comes from somebody who isn't among its contacts, and doesn't say
    /// so either. Our app adds them by itself. Whoever has another one hears from the board how to do
    /// that, once for each sender. The link is a message of its own, so that it can be copied.
    /// If that arrives, the radio is there. If not, it counts like another try of the locked one.
    /// True if that is on its way now.
    #[inline(never)]
    fn introduce(&mut self, u: u8, id: u32, disk: &mut impl Disk) -> bool {
        // Also space and airtime for the answers to somebody else, see `hand_out`. At slow rates there
        // is never enough for these two, both sent twice, and then nobody has to wait for them
        let both = 4 * airtime(PART, self.sf, self.bw);
        if self.waiting as usize + 6 > QUEUE || self.air < HALL_AIR_MAX / 6 + both {
            return false;
        }
        let stranger = self.stranger(u, id, disk).filter(|s| !self.introduced.contains(&s.1));
        let key = |u: u8| self.users.get(u as usize).map(|x| x.key);
        let Some((author, pair)) = stranger else { return false };
        let (Some(to), Some(theirs)) = (key(u), key(author)) else { return false };
        let mut name = Buf::<12>::new();
        name.put(self.name(author));
        let name = name.get();
        let mut text = Buf::<PART>::new();
        let about = About { user: u, room: QUEUE_ROOM, read: id, at: pair, ..ANSWER };
        if !self.introduced.contains(&(pair & !1)) {
            for part in [OWN, name, b" wants to write to you, but your radio may not know ", name, b" yet. Copy the next message to add ", name, b" to your contacts."] {
                text.put(part);
            }
            self.reply(&to, text.get(), about);
            // If this isn't confirmed, the next one doesn't go out either
            if let Some(words) = self.queue.get_mut((self.head as usize + self.waiting as usize + QUEUE - 1) % QUEUE) {
                words.more = true;
            }
        }
        text.clear();
        text.put(b"meshcore://contact/add?name=");
        text.escaped(name);
        text.put(b"&public_key=");
        let from = text.n;
        for b in theirs {
            text.hex(b);
        }
        // As in all other links
        text.b.get_mut(from..).unwrap_or(&mut []).make_ascii_lowercase();
        text.put(b"&type=1");
        self.reply(&to, text.get(), about);
        true
    }

    fn is_member(&self, u: u8) -> bool {
        self.users.get(..self.user_count as usize).and_then(|all| all.get(u as usize)).is_some_and(|x| x.level >= MEMBER && !x.clash && !x.is(GONE))
    }

    /// The radio whose key begins like this, if there is only one here.
    fn radio_by_hash(&self, hash: u8) -> Option<u8> {
        let mut all = (0..self.user_count).filter(|u| self.is_member(*u) && self.users.get(*u as usize).is_some_and(|x| byte(&x.key, 0) == hash));
        all.next().filter(|_| all.next().is_none())
    }

    /// Which radio of this account can open what is in there.
    fn radio_for(&self, account: u8, raw: &[u8]) -> Option<u8> {
        let to = parts(raw).2.first()?;
        self.radios(account).find(|r| self.users.get(*r as usize).is_some_and(|x| byte(&x.key, 0) == *to))
    }

    fn has_an_app(&self, radio: u8) -> bool {
        self.users.get(radio as usize).is_some_and(|x| x.is(APP))
    }

    /// Whether a packet with these two could be a private message between people here.
    pub fn between(&self, to: u8, from: u8) -> bool {
        let both = self.radio_by_hash(to).zip(self.radio_by_hash(from));
        LINKS && both.is_some_and(|(to, from)| self.main(to) != self.main(from))
    }

    /// What is in the record of a locked message: its date, and in `raw` what `parts` is for.
    fn unlocked_record(&self, m: &Message, disk: &mut impl Disk, raw: &mut Buf<{ LOCK + 1 }>) -> Option<u32> {
        self.read_record(m, disk, raw).flatten()
    }

    /// The same, but None only if the chip didn't give all of it. If there is something else, the
    /// answer is Some(None), and that stays so.
    fn read_record(&self, m: &Message, disk: &mut impl Disk, raw: &mut Buf<{ LOCK + 1 }>) -> Option<Option<u32>> {
        let mut rec = [0u8; 260];
        if disk.read(m.at, &mut rec) < 3 + m.len as usize {
            return None;
        }
        let body = rec.get(3..).and_then(|b| b.get(..m.len as usize)).filter(|b| is_locked(m.room) && u32at(b, 0) == m.id);
        Some(body.and_then(|b| marked(b.get(LOCKED..)?, raw).then(|| u32at(b, 7))))
    }

    fn save_locked(&mut self, room: u8, from: u8, to: u8, date: u32, raw: &[u8], disk: &mut impl Disk) -> bool {
        let (mut coded, id) = (Buf::new(), self.last_id + 1);
        unmarked(raw, &mut coded) && self.save(disk, b'P', &[&id.to_le_bytes(), &[on_chip(room), from, to], &date.to_le_bytes(), coded.get()])
    }

    /// The radio heard a private message from one person here to another. It's locked, so all the
    /// board can do is keep it and send it again. Returns whether that is taken care of.
    pub fn overheard(&mut self, heard: &Overheard, now: Now, disk: &mut impl Disk) -> bool {
        let Overheard { packet, way, receipt, on_radio, ago } = *heard;
        let now = self.dated(now);
        if !self.between(byte(packet, 0), byte(packet, 1)) || !(20..=184).contains(&packet.len()) {
            return false;
        }
        let (Some(radio), Some(from)) = (self.radio_by_hash(byte(packet, 0)), self.radio_by_hash(byte(packet, 1))) else { return false };
        let (to, from) = (self.main(radio), self.main(from));
        let mut raw = Buf::new();
        // Other tries of the same message differ only in the first block, which has the time and
        // which try it is. But so do "Come at 5pm tomorrow" and "Come at 6pm tomorrow". So of
        // those that look alike the first and the latest one stay: if the second one is another
        // message, it's there too. If one block is all there is, all of them stay
        let (mut there, mut alike, mut latest) = (None, 0, None);
        // Whoever plays a packet again can make up a receipt too. So only one with that number
        // says that the radio has it. What fits best counts: the same packet with that number, then
        // the number if the app of the sender named it, then the same packet, and then the number
        let mut best = 0;
        for m in self.all().rev().filter(|m| is_locked(m.room) && (m.from, m.to) == (from, to)).take(LATEST) {
            let Some(date) = self.unlocked_record(m, disk, &mut raw) else { continue };
            let (numbers, _, packed) = parts(raw.get());
            let known = receipt > 0 && numbers.as_chunks::<4>().0.contains(&receipt.to_le_bytes());
            let fits = match (packed == packet, known) {
                (true, true) => 4,
                (false, true) if m.room & ASKED_FOR > 0 => 3,
                (true, false) => 2,
                (false, true) => 1,
                _ => 0,
            };
            if fits > best {
                (there, best) = (Some(m.id), fits);
            }
            // Without a receipt it doesn't matter which one it is
            if fits == 4 || (fits > 0 && !(on_radio && receipt > 0)) {
                break;
            }
            if on_chip(m.room) & !WANTED == QUEUE_ROOM && packet.len() > 20 && now.unix.saturating_sub(date) < 600 && packed.get(20..) == packet.get(20..) {
                (alike, latest) = (alike + 1, latest.or(Some(m.id)));
            }
        }
        if let Some(id) = there {
            if on_radio && best != 2 {
                self.on_radio(id, best == 4, disk);
            }
            return true;
        }
        // Without an app that says what it has, the receipt of the radio is all there is
        if on_radio && !self.has_an_app(radio) {
            return true;
        }
        let room = QUEUE_ROOM | if on_radio { ON_RADIO } else { 0 };
        self.new_hour(now);
        let two = |m: &&Message| (on_chip(m.room) & !WANTED, m.from, m.to) == (room, from, to);
        let have = self.all().filter(two).count();
        if have >= match self.favours / FAVOURS_HOUR { 0 => usize::MAX, 1 => A_FEW, 2 => 1, _ => 0 } {
            return false;
        }
        let any = || self.all().filter(|m| is_locked(m.room) && !is_mail(m.room) && m.room & DONE == 0);
        let oldest = if alike > 1 && !on_radio {
            latest.and_then(|id| self.numbered(id))
        } else if have >= if on_radio { FAVOURS_ON_RADIO } else { FAVOURS } {
            self.all().find(two)
        } else if any().count() >= ALL_FAVOURS {
            // With more than 16 people some share a place, so the ones there are counted again
            let place = |m: &Message| (m.from.rotate_left(4) ^ m.to) as usize;
            let mut many = [0u8; 256];
            for m in any() {
                if let Some(n) = many.get_mut(place(m)) {
                    *n = n.saturating_add(1);
                }
            }
            let most = many.iter().max().copied().unwrap_or(0);
            let crowd = || any().filter(|m| many.get(place(m)) == Some(&most));
            let same = |x: &Message| crowd().filter(|m| (m.from, m.to) == (x.from, x.to)).count();
            let theirs = crowd().max_by_key(|m| (same(m), u32::MAX - m.id));
            // Only from those who still have as many as these two afterwards
            let from_many = theirs.filter(|m| same(m) > have + 1).or_else(|| self.all().find(two));
            let old = || any().next().filter(|m| self.unlocked_record(m, disk, &mut raw).is_some_and(|d| now.unix.saturating_sub(d) > DAY * 60));
            let Some(oldest) = from_many.or_else(old) else { return false };
            Some(oldest)
        } else {
            None
        };
        let oldest = oldest.copied();
        self.favours = self.favours.saturating_add(1);
        // The way is only good to have
        let way = Some(way).filter(|w| RECEIPTS + 1 + w.len() + packet.len() <= LOCK).unwrap_or(&[]);
        raw.clear();
        let whole = raw.put(&receipt.to_le_bytes()) && raw.put(&[0; RECEIPTS - 4]) && raw.put(&[way.len() as u8]) && raw.put(way) && raw.put(packet);
        // If nothing else waits for this radio, there is no reason to wait any more
        let waits = self.failures(radio, true) > 0 || self.waits(radio, true);
        let alone = waits && !self.any_for(radio, 0, disk);
        let kept = whole && self.save_locked(room, from, to, now.unix.saturating_sub(ago), raw.get(), disk);
        if alone && kept {
            self.wait(radio, true, 0, 0);
        }
        // Only now, or a power cut in between would take both
        if let Some(oldest) = oldest.filter(|_| kept) {
            self.erase(&oldest, disk);
        }
        self.fresh = true;
        kept
    }

    /// A locked message to be sent as it is: the numbers of its receipts, 16 bytes, how long the
    /// way is and the way as the radio gave it to `overheard`, and the packet.
    pub fn locked(&self, id: u32, disk: &mut impl Disk, out: &mut Buf<512>) -> bool {
        let mut raw = Buf::new();
        let there = self.numbered(id).copied().is_some_and(|m| m.room & DONE == 0 && self.unlocked_record(&m, disk, &mut raw).is_some());
        out.clear();
        there && out.put(raw.get())
    }

    /// The radio has it. Then other tries of the same message are of no use any more. False if
    /// the chip doesn't work, or it is gone. If it's exactly this packet that the radio has
    /// confirmed, it isn't uncertain any more.
    fn on_radio(&mut self, id: u32, exact: bool, disk: &mut impl Disk) -> bool {
        self.erase_tries(&[id], disk) && self.only_on_radio(id, exact, disk)
    }

    fn only_on_radio(&mut self, id: u32, exact: bool, disk: &mut impl Disk) -> bool {
        let Some(m) = self.numbered(id).copied().filter(|m| is_locked(m.room) && m.room & DONE == 0) else { return false };
        let mut raw = Buf::new();
        if self.unlocked_record(&m, disk, &mut raw).is_none() {
            return false;
        }
        if self.radio_for(m.to, raw.get()).is_some_and(|r| self.has_an_app(r)) {
            let less = WANTED | if exact { UNSURE } else { 0 };
            self.save(disk, b'H', &[&id.to_le_bytes(), &[on_chip(m.room | ON_RADIO) & !less]])
        } else {
            self.erase(&m, disk)
        }
    }

    /// The other tries of these messages go, as far as the app of the sender said which they are:
    /// anybody near can make up a receipt. Of those that are in the list themselves the first one
    /// stays. All at once, because hundreds can wait, and the radio hears nothing meanwhile. False
    /// if the chip doesn't work. By itself, because the stack is small.
    #[inline(never)]
    fn erase_tries(&mut self, ids: &[u32], disk: &mut impl Disk) -> bool {
        let named = |m: &Message| is_locked(m.room) && m.room & ASKED_FOR > 0;
        let (mut these, mut count) = ([(0, (0, 0), 0); AT_ONCE], 0);
        for id in ids {
            let Some(m) = self.numbered(*id).copied().filter(named) else { continue };
            let Some(number) = first_receipt(&m, disk) else { return false };
            if let Some(this) = these.get_mut(count).filter(|_| number > 0) {
                *this = (m.id, (m.from, m.to), number);
                count += 1;
            }
        }
        let these = these.get(..count).unwrap_or(&[]);
        if these.is_empty() {
            return true;
        }
        let mut fine = true;
        for n in 0..self.message_count as usize {
            let Some(x) = self.messages.get(n).copied().filter(named) else { continue };
            if these.iter().all(|t| t.1 != (x.from, x.to)) {
                continue;
            }
            let Some(number) = first_receipt(&x, disk) else { return false };
            if these.iter().find(|t| t.2 == number && t.1 == (x.from, x.to)).is_some_and(|t| t.0 != x.id) {
                fine &= self.erase(&x, disk);
            }
        }
        fine
    }

    /// The app of the recipient has it, so the packet goes. If the sender has an app too, it
    /// gets to know that from what is left.
    fn on_phone(&mut self, m: &Message, disk: &mut impl Disk) -> bool {
        let mut raw = Buf::new();
        // If the chip can't be read just now, the app says it again later
        let Some(date) = self.unlocked_record(m, disk, &mut raw) else { return false };
        if !self.radios(m.from).any(|r| self.has_an_app(r)) {
            return self.erase(m, disk);
        }
        let (receipts, _, packet) = parts(raw.get());
        let mut rest = [0u8; RECEIPTS + 2];
        copy(&mut rest, receipts);
        if let Some(len) = rest.last_mut() {
            *len = packet.len() as u8;
        }
        let done = |x: &&Message| is_locked(x.room) && x.room & DONE > 0;
        // With the same number, so it takes the place of the other one
        let what = [QUEUE_ROOM | DONE | ON_RADIO, m.from, m.to];
        if !(unmarked(&rest, &mut raw) && self.save(disk, b'P', &[&m.id.to_le_bytes(), &what, &date.to_le_bytes(), raw.get()])) {
            return false;
        }
        let gone = wipe(disk, m.at);
        let oldest = self.all().find(done).copied().filter(|_| self.all().filter(done).count() > MOST_DONE);
        if let Some(oldest) = oldest {
            self.erase(&oldest, disk);
        }
        gone
    }

    /// Drop the first queue entry. True if the next one continues it.
    fn next(&mut self) -> bool {
        let more = self.queue.get(self.head as usize).is_some_and(|q| q.more);
        self.head = (self.head + 1) % QUEUE as u8;
        self.waiting = self.waiting.saturating_sub(1);
        self.tries = 0;
        self.flooded = false;
        self.in_air = false;
        if LINKS {
            (self.again, self.went) = (false, false);
        }
        self.early = false;
        self.acks = [0; 4];
        more && self.waiting > 0
    }

    fn handle(&mut self, f: &[u8], now: Now, disk: &mut impl Disk, r: &mut Answer) {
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
                        // Elsewhere this bit is about telemetry
                        self.held_user = self.hall() && byte(f, 34) & 3 != 0;
                        self.held_matches = self.held_matches.saturating_add(1);
                    }
                }
                self.busy = CONTACTS;
                self.due = now.ms + 5_000;
            }
            (CONTACTS, _) => {
                let mut held = Buf::new();
                core::mem::swap(&mut held, &mut self.held);
                if self.held_matches == 1 {
                    let key = self.held_key;
                    self.message(&key, None, held.get(), now, disk, r);
                }
            }
            (START, 5) => {
                self.hall = byte(f, 1) == ROOM_SERVER;
                // Something may have come in just before the power went
                self.fresh |= self.hall();
                self.quarter_at = now.ms;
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
                if LINKS {
                    self.went = true;
                    if let Some(u) = self.queue.get(self.head as usize).filter(|q| is_locked(q.room) && q.at == 0).map(|q| q.user) {
                        let account = self.main(u);
                        self.kept.set(account, false);
                        self.any_order.set(account, false);
                    }
                    self.fresh |= self.refused > 0;
                    self.refused = 0;
                }
                self.due = now.ms + (u32at(f, 6) as u64).clamp(1_000, 50_000) * 6 / 5;
            }
            (SEND, _) => {
                self.in_air = true;
                self.due = now.ms + 5_000;
            }
            (SYNC, 7 | 16) => {
                self.todo |= SYNC;
                self.incoming(f.get(if code == 16 { 4 } else { 1 }..).unwrap_or(&[]), now, disk, r);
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

    /// The account that this key, or its first six bytes, belongs to.
    fn who(&self, key: &[u8]) -> Option<u8> {
        let mut users = self.users.iter().take(self.user_count as usize);
        users.position(|u| !u.is(GONE) && key.get(..6).is_some_and(|k| u.key.starts_with(k))).map(|i| i as u8)
    }

    /// For radios where people log in: call this for everybody who does, before
    /// passing on what they write. The role is what they proved to be.
    ///
    /// Members then get what they missed. Newcomers are told what to do, once.
    pub fn login(&mut self, key: &[u8; 32], role: Role, disk: &mut impl Disk) {
        self.known(key, Some(role == Role::Owner));
        self.arrivals = true;
        match self.who(key) {
            Some(u) => {
                if role != Role::Guest && self.hall() && self.users.get(u as usize).is_some_and(|x| x.key == *key) {
                    self.adopt(self.main(u), disk);
                }
                // Nobody should tell guests what was meant for a private room
                self.enter(u, self.home(u));
                self.arrive(u, disk);
            }
            None if self.greeted.contains(&hash(self.seed, &[key])) => {}
            None => self.welcome(key),
        }
    }

    /// Somebody got in although the password they gave was wrong, because the door
    /// is open. Otherwise they wonder why they aren't who they wanted to be. `late`
    /// if it was one too many, and not even compared. Call this after `login`.
    pub fn wrong(&mut self, key: &[u8; 32], late: bool) {
        let u = self.who(key).unwrap_or(NOBODY);
        let guest = !self.users.get(u as usize).is_some_and(|u| u.trusted());
        let text: &[u8] = match (late, guest) {
            (true, _) => b"Too many wrong passwords. Try again in an hour.",
            (_, true) => b"You're in as a guest. That password was wrong.",
            _ => b"You're in, but that password was wrong.",
        };
        self.reply(key, text, About { user: u, ..ANSWER });
    }

    /// The app of somebody who logged in still has the room open. Apps say so
    /// every minute or two. Strangers get nothing for it.
    pub fn stay(&mut self, key: &[u8; 32], disk: &mut impl Disk) {
        let Some(u) = self.who(key).filter(|u| self.users.get(*u as usize).is_some_and(|x| x.key == *key)) else { return };
        let left = self.helping.get(u as usize).copied().unwrap_or(0);
        self.arrive(u, disk);
        // Only those who have read everything get a new helping. What piled up
        // before could take all the airtime, so they still have to ask for that.
        if self.behind(u) {
            if let Some(n) = self.helping.get_mut(u as usize) {
                *n = left;
            }
        }
    }

    /// From now on this is the account of a user.
    fn adopt(&mut self, account: u8, disk: &mut impl Disk) -> bool {
        let u = account;
        let Some(x) = self.users.get(u as usize).copied() else { return false };
        let owner = x.level == SYSOP;
        let level = if owner { x.was } else { x.level };
        // Whoever was thrown out doesn't get back in with the password
        if (x.is(USER) && level >= MEMBER) || (level == BANNED && !owner) {
            return false;
        }
        self.settle(u, disk);
        let ok = level >= MEMBER || self.save(disk, b'L', &[&[u, MEMBER]]);
        let ok = ok && self.save(disk, b'F', &[&[u, x.flags & !WARNED | USER]]);
        if let Some(x) = self.users.get_mut(u as usize) {
            x.own(owner);
        }
        if ok {
            // A few recent posts, not everything there ever was
            let recent = self.last_id.saturating_sub(RECENT);
            for r in 0..ROOMS as u8 {
                if !self.is_closed(r) {
                    continue;
                }
                for u in 0..self.user_count {
                    if self.main(u) != account {
                        continue;
                    }
                    if let Some(m) = self.marks.get_mut(u as usize).and_then(|m| m.get_mut(r as usize)) {
                        *m = recent.max(*m);
                    }
                    self.save_mark(u, r, disk);
                }
            }
            self.go_home(account);
            self.fresh = true;
        }
        ok
    }

    /// Make a private room, or turn this one into one.
    fn close(&mut self, room: Option<u8>, name: &[u8], disk: &mut impl Disk) -> bool {
        let free = (MAIL + 1..ROOMS as u8).find(|i| self.room_name(*i).is_empty());
        if room.is_some_and(|i| self.is_log(i)) {
            return false;
        }
        // First that it is private: a power failure must not leave it open
        let done = match (room, free) {
            (Some(i), _) if i > MAIL => self.save(disk, b'K', &[&[i, 1]]),
            (None, Some(i)) => self.save(disk, b'K', &[&[i, 1]]) && self.save(disk, b'R', &[&[i], name]),
            _ => false,
        };
        for u in 0..self.user_count {
            let room = self.users.get(u as usize).map_or(LOBBY, |u| u.room);
            if done && (room == LOBBY || !self.may_see(u, room)) {
                self.enter(u, self.home(u));
            }
        }
        done
    }

    fn is_log(&self, room: u8) -> bool {
        self.logs.get(room as usize).is_some_and(|c| *c != 0)
    }

    /// What was heard on a channel that is open to everybody. That goes first.
    fn passes(&self, m: &Message) -> bool {
        LINKS && m.from == HEARD && !self.is_closed(m.room)
    }

    fn key_of(&self, room: u8) -> Option<[u8; 16]> {
        self.channels.iter().find(|c| c.0 == room && room > MAIL).map(|c| c.1)
    }

    /// The channels to listen to: which room, the key, and if only users see it.
    pub fn channel(&self, n: u8) -> Option<(u8, [u8; 16], bool)> {
        let (room, key) = match n.checked_sub(1) {
            None => (self.log_room().filter(|_| self.logs())?, PUBLIC_KEY),
            Some(n) => self.channels.get(n as usize).copied().filter(|c| c.0 > 0)?,
        };
        Some((room, key, self.is_closed(room)))
    }

    pub fn channel_name(&self, room: u8) -> &[u8] {
        self.room_name(room)
    }

    /// Which room a channel with this name has or would get, and if it is there already.
    /// None if that isn't possible: no space, or no good name.
    pub fn place_for_channel(&self, name: &[u8], on: bool) -> Option<(u8, bool)> {
        let there = (0..ROOMS as u8).find(|i| self.room_name(*i).eq_ignore_ascii_case(name));
        let ok = (1..=15).contains(&name.len()) && !name.iter().any(|c| *c <= 32 || *c == 127);
        if !ok || name.eq_ignore_ascii_case(LOG_NAME) || there.is_some_and(|i| !self.is_log(i)) {
            return None;
        }
        let listens = there.is_some_and(|i| self.key_of(i).is_some());
        if on && !listens && !self.channels.iter().any(|c| c.0 == 0) {
            return None;
        }
        let free = (MAIL + 1..ROOMS as u8).find(|i| on && self.room_name(*i).is_empty());
        there.or(free).map(|i| (i, there.is_some()))
    }

    /// Listen to one more channel, or to the same one with another key. Or without a key,
    /// no longer. Then what is there stays until it is too old.
    pub fn set_channel(&mut self, name: &[u8], key: Option<&[u8; 16]>, private: bool, disk: &mut impl Disk) -> bool {
        let Some((i, there)) = self.place_for_channel(name, key.is_some()) else { return false };
        let private = if there { self.is_closed(i) } else { private };
        let kind = |on: u8| on | if private { LOG_PRIVATE } else { 0 };
        match key {
            Some(key) => self.save(disk, b'K', &[&[i, kind(LOG_ON)], key]) && (there || self.save(disk, b'R', &[&[i], name])),
            None => self.save(disk, b'K', &[&[i, kind(LOG_OFF)]]),
        }
    }

    /// This was on a channel, and somebody deleted it.
    fn was_deleted(&self, date: u32, text: &[u8]) -> bool {
        self.deleted.contains(&(date, u32::from_le_bytes(sync::fingerprint(date, text))))
    }

    fn log_room(&self) -> Option<u8> {
        (MAIL + 1..ROOMS as u8).find(|i| self.is_log(*i) && self.room_name(*i) == LOG_NAME)
    }

    /// Whether the radio should tell what it hears on the channel that everybody has.
    pub fn logs(&self) -> bool {
        self.log_room().is_some_and(|i| self.logs.get(i as usize) == Some(&LOG_ON))
    }

    /// Start a log of that channel, or stop writing to it. The first time, this makes a
    /// room for it. What is in there stays until it is too old.
    pub fn set_log(&mut self, on: bool, disk: &mut impl Disk) -> bool {
        if on == self.logs() {
            return true;
        }
        let there = self.log_room();
        let free = (MAIL + 1..ROOMS as u8).find(|i| self.room_name(*i).is_empty());
        let Some(i) = there.or(free) else { return false };
        self.save(disk, b'K', &[&[i, if on { LOG_ON } else { LOG_OFF }]]) && (there.is_some() || self.save(disk, b'R', &[&[i], LOG_NAME]))
    }

    /// What can be written down in an hour begins again.
    fn new_hour(&mut self, now: Now) {
        let hour = (now.ms / 3_600_000) as u32;
        if hour != self.log_hour {
            (self.log_hour, self.log_count, self.favours) = (hour, [0; ROOMS], 0);
        }
    }

    /// The radio heard this on the channel of that room. Returns whether it was written down.
    pub fn heard(&mut self, room: u8, date: u32, text: &[u8], now: Now, disk: &mut impl Disk) -> bool {
        let (text, now) = (clean(text), self.dated(now));
        self.new_hour(now);
        let often = self.log_count.get(room as usize).is_none_or(|n| *n >= LOG_HOUR);
        if text.get().trim_ascii().is_empty() || often || self.logs.get(room as usize) != Some(&LOG_ON) {
            return false;
        }
        if self.was_deleted(date, text.get()) {
            return false;
        }
        // After a restart, the radio doesn't know any more what it heard already
        let len = text.n + 11;
        for m in self.all().rev().filter(|m| m.from == HEARD && m.room == room).take(50).filter(|m| m.len as usize == len) {
            let mut rec = [0u8; 260];
            disk.read(m.at, &mut rec);
            let body = rec.get(3..3 + len).unwrap_or(&[]);
            if u32at(body, 7) == date && body.get(11..) == Some(text.get()) {
                return false;
            }
        }
        if let Some(n) = self.log_count.get_mut(room as usize) {
            *n += 1;
        }
        // The dates in there don't count, so note once a day how late it is
        if now.unix / 86_400 > self.date / 86_400 {
            self.save(disk, b'T', &[&self.quarter.to_le_bytes(), &now.unix.to_le_bytes()]);
        }
        let id = self.last_id + 1;
        let kept = self.save(disk, b'P', &[&id.to_le_bytes(), &[room, HEARD, NOBODY], &date.to_le_bytes(), text.get()]);
        let first = self.days_from.checked_sub(1).filter(|_| kept && room == self.days_room);
        if let Some((count, check)) = first.and_then(|f| (date / 86_400).checked_sub(f)).and_then(|d| self.days.get_mut(d as usize)) {
            *count += 1;
            *check ^= u32::from_le_bytes(sync::fingerprint(date, text.get()));
        }
        kept
    }

    fn is_closed(&self, room: u8) -> bool {
        self.closed.get(room as usize).is_some_and(|c| *c)
    }

    fn trusted(&self, u: u8) -> bool {
        self.users.get(u as usize).is_some_and(|u| u.trusted())
    }

    /// Where somebody starts, and what they write goes: for users the first of
    /// the private rooms.
    fn home(&self, u: u8) -> u8 {
        // Not a channel: nobody can write there
        let private = |r: &u8| self.is_closed(*r) && !self.is_log(*r) && !self.room_name(*r).is_empty();
        (0..ROOMS as u8).find(private).filter(|_| self.trusted(u)).unwrap_or(LOBBY)
    }

    /// All radios of an account start again where it starts now.
    fn go_home(&mut self, account: u8) {
        for u in 0..self.user_count {
            if self.main(u) == account {
                self.enter(u, self.home(u));
            }
        }
    }

    /// Whether they get to know about this room at all.
    fn may_see(&self, u: u8, room: u8) -> bool {
        !self.is_closed(room) || self.trusted(u)
    }

    /// The account with this number: its key, and whether it is a user's. A guest
    /// who isn't approved yet counts as nobody. There are `accounts` of them.
    pub fn account(&self, i: u8) -> Option<(&[u8; 32], bool)> {
        let u = self.users.get(..self.user_count as usize)?.get(i as usize)?;
        (u.level >= MEMBER && !u.clash).then_some((&u.key, u.trusted()))
    }

    pub fn accounts(&self) -> u8 {
        self.user_count
    }

    /// The same for a key, or its first six bytes.
    pub fn account_of(&self, key: &[u8]) -> Option<(&[u8; 32], bool)> {
        self.account(self.who(key)?).filter(|(k, _)| k.starts_with(key))
    }

    /// The date on their last message, by their own clock, or 0. After a restart the
    /// radio has to refuse whatever is older: what somebody recorded must not work a
    /// second time. Also for accounts that were deleted.
    pub fn last_sent(&self, key: &[u8; 32]) -> u32 {
        let all = self.users.iter().take(self.user_count as usize);
        all.filter(|u| u.key == *key).map(|u| u.sent).max().unwrap_or(0)
    }

    /// Somebody wrote with a clock that was far ahead, and since they put it right
    /// everything from them looks old. No date is later than `now` after this.
    pub fn forgive(&mut self, now: u32, disk: &mut impl Disk) {
        for i in 0..self.user_count {
            if let Some(u) = self.users.get(i as usize).copied().filter(|u| u.sent > now || u.wrote > now) {
                self.save(disk, b'W', &[&[i], &u.sent.min(now).to_le_bytes(), &u.wrote.min(now).to_le_bytes()]);
            }
        }
    }

    /// The sysop's own words for newcomers, 100 bytes at most. A new board has
    /// none, so call this after every start.
    pub fn greet(&mut self, text: &[u8]) {
        self.greeting.clear();
        self.greeting.put(clean(text).get().trim_ascii());
    }

    /// Limited, so two bots can't greet each other forever.
    fn welcome(&mut self, key: &[u8; 32]) {
        if self.welcomes < WELCOMES {
            self.welcomes += 1;
            let id = hash(self.seed, &[key]);
            if !self.greeted.contains(&id) {
                if let Some(g) = self.greeted.get_mut(self.greeted_next as usize % 16) {
                    *g = id;
                }
                self.greeted_next = self.greeted_next.wrapping_add(1);
            }
            let mut r = Buf::<PART>::new();
            if self.greeting.n > 0 {
                r.put(self.greeting.get());
                r.put(b"\n");
                r.put(JOIN);
            } else {
                r.put(JOIN);
                r.put(b", like REGISTER anna");
            }
            self.reply(key, r.get(), ANSWER);
        }
    }

    /// Message layout: key prefix (6), path, type, time (4), text.
    fn incoming(&mut self, m: &[u8], now: Now, disk: &mut impl Disk, r: &mut Answer) {
        let id = hash(self.seed, &[m.get(..6).unwrap_or(&[]), m.get(8..).unwrap_or(&[])]);
        if m.len() <= 12 || byte(m, 7) != 0 || self.seen.contains(&id) {
            return;
        }
        // The sender's app repeats a message when our receipt got lost
        if let Some(s) = self.seen.get_mut(self.seen_next as usize % 32) {
            *s = id;
        }
        self.seen_next = self.seen_next.wrapping_add(1);
        match self.who(m).and_then(|i| self.users.get(i as usize).map(|u| (i, u))) {
            Some((_, u)) if u.clash || u.level == BANNED => {}
            Some((i, u)) => {
                let key = u.key;
                self.message(&key, Some(i), m, now, disk, r);
            }
            None => {
                self.held.clear();
                self.held.put(m);
                self.todo |= CONTACTS;
            }
        }
    }

    // Commands

    fn message(&mut self, key: &[u8; 32], who: Option<u8>, m: &[u8], now: Now, disk: &mut impl Disk, r: &mut Answer) {
        let text = clean(m.get(12..).unwrap_or(&[]));
        let text = text.get().trim_ascii();
        let (verb, arg) = word(text.strip_prefix(b"!").unwrap_or(text));
        r.clear();
        let (mut room, mut read) = (LOBBY, 0);
        let mut report = false;
        let is = |w: &[u8]| arg.is_empty() && verb.eq_ignore_ascii_case(w);
        // Until somebody approved them they are strangers like any other
        let member = who.filter(|u| self.users.get(*u as usize).is_some_and(|u| u.level >= MEMBER));
        match self.calls.get_mut(member.map_or(USERS, |u| u as usize)) {
            Some(n) if *n < CALLS => *n += 1,
            // Said once, because what they wrote is not kept
            Some(n) if *n == CALLS && member.is_some() => {
                *n += 1;
                self.reply(key, b"Too fast: that one was not kept. Try again in a minute.", About { user: who.unwrap_or(NOBODY), ..ANSWER });
                return;
            }
            _ => return,
        }

        let theirs = u32at(m, 8);
        let owner = who.and_then(|u| self.users.get(u as usize)).is_some_and(|u| u.level == SYSOP);
        if owner && theirs > now.unix.saturating_add(120) {
            self.clock = theirs;
            self.todo |= TIME;
            self.later(theirs);
        }

        if is(b"PING") {
            r.put(b"pong");
            if byte(m, 6) != 0xFF {
                r.put(b", hops: ");
                r.num(byte(m, 6) as u32 & 63);
            }
        } else if is(b"MESH") {
            report = true;
            self.summary(now, r);
        } else if let Some(u) = who {
            (room, read) = self.member(u, text, now, disk, r);
        } else if verb.eq_ignore_ascii_case(b"REGISTER") {
            self.register(key, arg, now, disk, r);
        } else if self.hall() && verb.eq_ignore_ascii_case(b"LINK") {
            self.link(key, arg, disk, r);
        } else {
            self.welcome(key);
        }
        // Every one, not only those that visibly change something: "C Lobby" decides
        // who can read what comes next. Strangers don't get to write anything
        if member.is_some() || (who.is_none() && self.who(key).is_some()) {
            // To the key, also if that has another place now, or no account any more
            for u in 0..self.user_count {
                if self.users.get(u as usize).is_some_and(|u| u.key == *key && theirs > u.sent) {
                    self.save(disk, b'W', &[&[u], &theirs.to_le_bytes()]);
                }
            }
        }
        if let Some(u) = self.who(key).filter(|_| who.is_some()) {
            self.arrive(u, disk);
        }
        // It may have an account only now, or another place
        let user = self.who(key).or(who).unwrap_or(NOBODY);
        self.reply(key, r.get(), About { user, room, read, report, ..ANSWER });
    }

    /// Queue a reply, split into messages. Nothing is ever cut off.
    fn reply(&mut self, to: &[u8; 32], mut text: &[u8], about: About) {
        // Leave space for the longest reply, so one is never queued by halves
        if self.waiting as usize + 4 > QUEUE {
            return;
        }
        // Strangers can't use up the airtime of those who belong here. Nor can
        // those whom nobody approved yet
        let member = self.users.get(about.user as usize).is_some_and(|u| u.level >= MEMBER);
        if self.hall() && !member && self.air < HALL_AIR_MAX / 2 {
            return;
        }
        // In a room, what the board says itself stands between what people wrote. Nothing in
        // front of posts, also not if somebody asked for a list of them: "#15 Bob: ..."
        let list = text.first() == Some(&b'#') && text.get(1).is_some_and(|c| c.is_ascii_digit());
        let mut sign: &[u8] = if self.hall() && about.from == NOBODY && !list && !text.starts_with(OWN) && !is_locked(about.room) { OWN } else { b"" };
        while !text.is_empty() {
            let mut end = text.len().min(PART - sign.len());
            // Not inside a character
            while end > 0 && end < text.len() && byte(text, end) & 0xC0 == 0x80 {
                end -= 1;
            }
            let Some((part, rest)) = text.split_at_checked(end.max(1)) else { return };
            let slot = (self.head as usize + self.waiting as usize) % QUEUE;
            let Some(q) = self.queue.get_mut(slot) else { return };
            q.to = *to;
            q.text.clear();
            q.text.put(sign);
            q.text.put(part);
            sign = b"";
            (q.user, q.room, q.report) = (about.user, about.room, about.report);
            (q.from, q.at) = (about.from, about.at);
            q.more = !rest.is_empty();
            q.read = if rest.is_empty() { about.read } else { 0 };
            self.waiting += 1;
            text = rest;
        }
    }

    fn find(&self, name: &[u8]) -> Option<u8> {
        self.named(name).filter(|i| self.users.get(*i as usize).is_some_and(|u| !u.is(GONE)))
    }

    /// Also deleted accounts, whose posts are still there.
    fn named(&self, name: &[u8]) -> Option<u8> {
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

    fn register(&mut self, key: &[u8; 32], name: &[u8], now: Now, disk: &mut impl Disk, r: &mut Answer) {
        let fine = (3..=12).contains(&name.len())
            && name.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'-' || *c == b'_');
        let waiting = self.users.iter().filter(|u| u.level == WAITING).count();
        let (owner, user) = (self.held_owner, self.held_user);
        // Whoever comes back while the last posts are still going doesn't find them again
        while LINKS && !self.settled {
            let before = self.log_end;
            self.clear_out(disk, MESSAGES);
            if !self.settled && self.log_end == before {
                r.put(b"That could not be kept. Please try again later.");
                return;
            }
        }
        // Somebody whose account was deleted gets their old place back
        let old = (0..self.user_count).find(|i| self.users.get(*i as usize).is_some_and(|u| u.is(GONE) && u.key == *key));
        let no: &[u8] = if !fine {
            b"Write REGISTER and a name of 3 to 12 letters or digits, like REGISTER anna"
        } else if [&b"sysop"[..], b"guest", b"permguest", b"user", b"admin"].iter().any(|w| name.eq_ignore_ascii_case(w))
            || self.named(name).is_some_and(|i| Some(i) != old)
        {
            b"That name is taken."
        } else if !owner && !user && waiting >= MOST_WAITING {
            b"Too many people are waiting to join. Try again later."
        } else {
            b""
        };
        if !no.is_empty() {
            r.put(no);
            return;
        }
        let minute = (now.ms / 60_000) as u32 + 1;
        let guest = self.hall() && !owner && !user;
        let oldest = self.joined.iter_mut().min();
        if let Some(until) = oldest.as_ref().filter(|m| guest && ***m > 0).map(|m| **m + DAY).filter(|m| *m > minute) {
            r.put(b"Enough new people for one day. Try again in ");
            let wait = until - minute;
            if wait >= 60 {
                r.num(wait / 60);
                r.put(b" h ");
            }
            r.num(wait % 60);
            r.put(b" min.");
            return;
        }
        let place = old.unwrap_or_else(|| self.free_place());
        if place as usize >= USERS || !self.save(disk, b'U', &[&[place, WAITING], key, name]) {
            r.put(b"Sorry, no space for new members.");
            return;
        }
        if let Some(u) = self.users.get_mut(place as usize) {
            (u.room, u.clash) = (LOBBY, false);
            u.own(owner);
        }
        if user {
            self.adopt(place, disk);
        }
        if owner && self.hall() {
            r.put(b"Welcome, sysop. When somebody wants to join, you get a message. HELP shows what you can do.");
        } else if owner {
            r.put(b"Welcome, sysop. H = help");
        } else if user {
            r.put(b"Welcome! You're in as a user. ");
            r.put(WRITE);
        } else {
            r.put(b"Welcome! An admin has to add you first.");
            if guest {
                self.request(place, now, disk);
                r.put(b" If you don't use it for 60 days, your account goes.");
                if let Some(m) = self.joined.iter_mut().min() {
                    *m = minute;
                }
            }
        }
    }

    /// Where a new account or radio can go. `USERS` or more if there is no space.
    fn free_place(&self) -> u8 {
        // Once the board is full, someone banned before ever being let in leaves
        // their place to others. Until then the ban is worth more.
        let full = self.user_count as usize >= USERS;
        (0..self.user_count).find(|i| self.unused(*i, full)).unwrap_or(self.user_count)
    }

    /// A place that nothing refers to: of a deleted account or, with `banned`, of
    /// somebody who was thrown out before they ever read or wrote anything.
    fn unused(&self, u: u8, banned: bool) -> bool {
        let never_in = banned && self.marks.get(u as usize).is_some_and(|m| m.iter().all(|n| *n == 0));
        self.users.get(u as usize).is_some_and(|x| x.is(GONE) || (never_in && x.level == BANNED && x.of == 0))
            && !self.messages.iter().any(|m| m.id > 0 && (m.from == u || m.to == u))
    }

    fn unread(&self, u: u8, room: u8) -> impl Iterator<Item = &Message> {
        let mark = self.marks.get(u as usize).and_then(|m| m.get(room as usize)).copied().unwrap_or(0);
        let me = self.main(u);
        self.in_room_after(u, room, mark).filter(move |m| m.from != me && m.from != HEARD)
    }

    /// Messages this user may see in this room, oldest first.
    fn in_room(&self, u: u8, room: u8) -> impl DoubleEndedIterator<Item = &Message> {
        self.in_room_after(u, room, 0)
    }

    fn in_room_after(&self, u: u8, room: u8, id: u32) -> impl DoubleEndedIterator<Item = &Message> {
        let me = self.main(u);
        let mine = move |m: &Message| !is_letter(room) || m.to == me || m.from == me;
        self.after(if self.may_see(u, room) { id } else { u32::MAX }).filter(move |m| m.room == room && mine(m))
    }

    fn name(&self, u: u8) -> &[u8] {
        until_zero(self.users.get(self.main(u) as usize).map_or(&[], |u| &u.name))
    }

    fn room_name(&self, i: u8) -> &[u8] {
        until_zero(self.rooms.get(i as usize).map_or(&[], |r| r))
    }

    /// Adds one message to the reply. False if it doesn't fit.
    fn show(&self, m: &Message, now: Now, disk: &mut impl Disk, r: &mut Answer) -> bool {
        // What is locked isn't a text
        if is_locked(m.room) {
            return true;
        }
        let mut rec = [0u8; 260];
        disk.read(m.at, &mut rec);
        let len = byte(&rec, 1) as usize;
        let body = rec.get(3..).and_then(|b| b.get(..len)).unwrap_or(&[]);
        // All of it or nothing
        let start = r.n;
        r.put(b"#");
        r.num(m.id);
        r.put(b" ");
        if m.from != HEARD {
            r.put(self.name(m.from));
            r.put(b" ");
        }
        r.ago(now.unix.saturating_sub(u32at(body, 7)));
        r.put(b": ");
        let fits = r.put(body.get(11..).unwrap_or(&[])) && r.put(b"\n") && r.n + 16 <= REPLY;
        if !fits {
            r.n = start;
        }
        // Keep space for the "more" hint
        fits
    }

    /// What a member writes is a post, unless it is exactly a command: "K" lists
    /// the rooms, "K thanks" is for everyone. An exclamation mark may come first.
    ///
    /// Returns the room and the message to mark as read once this reply arrives.
    fn member(&mut self, u: u8, text: &[u8], now: Now, disk: &mut impl Disk, r: &mut Answer) -> (u8, u32) {
        let Some(&User { level, room, .. }) = self.users.get(u as usize) else { return (0, 0) };
        let me = self.main(u);
        let (verb, arg) = word(text.strip_prefix(b"!").unwrap_or(text));
        let is = |w: &[u8]| verb.eq_ignore_ascii_case(w);
        let alone = arg.is_empty();
        let one = !alone && !arg.contains(&b' ');
        let id = number(arg);
        let by_name = |i: &u8| !alone && self.may_see(u, *i) && self.room_name(*i).eq_ignore_ascii_case(arg);
        let named = (0..ROOMS as u8).find(by_name);
        let about = |c: &&(&[u8], u8, &[u8])| c.0.eq_ignore_ascii_case(arg);
        if level < MEMBER {
            r.put(b"An admin has to add you first.");
        } else if self.hall() && (is(b"H") || is(b"HELP") || is(b"?")) && EXPLAINED.iter().any(|c| about(&c)) {
            match EXPLAINED.iter().rfind(|c| about(c) && c.1 <= level) {
                Some(c) => _ = r.put(c.2),
                None => self.help(u, level, r),
            }
        } else if is(b"M") && !alone {
            // Never a post, whatever follows: it was meant for one person
            self.mail(u, arg, now, disk, r);
        } else if is(b"M") {
            return (MAIL, self.read_mail(u, now, disk, r));
        } else if is(b"N") && alone {
            if !self.hall() {
                return (room, self.read_new(u, room, now, disk, r));
            } else if self.next_in(u, |_| true).is_none() {
                r.put(b"Nothing new.");
            }
            // Otherwise it comes by itself
        } else if is(b"G") && alone && !self.hall() {
            let next = (0..ROOMS as u8).map(|i| (room + i) % ROOMS as u8).find(|i| self.unread(u, *i).next().is_some());
            let next = next.unwrap_or(room);
            self.enter(u, next);
            r.put(b"[");
            r.put(self.room_name(next));
            r.put(b"]\n");
            return (next, self.read_new(u, next, now, disk, r));
        } else if is(b"R") && (alone || id.is_some()) {
            self.look_back(u, room, id.unwrap_or(u32::MAX), now, disk, r);
        } else if is(b"K") && alone {
            for i in 0..ROOMS as u8 {
                if self.room_name(i).is_empty() || !self.may_see(u, i) {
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
        } else if is(b"C") && (alone || id.is_some() || named.is_some()) {
            let i = id.map(|n| u8::try_from(n.wrapping_sub(1)).unwrap_or(NOBODY)).or(named);
            match i.filter(|i| !self.room_name(*i).is_empty() && self.may_see(u, *i)) {
                Some(MAIL) => return (MAIL, self.read_mail(u, now, disk, r)),
                Some(i) => {
                    self.enter(u, i);
                    r.put(self.room_name(i));
                    if self.is_log(i) {
                        r.put(b": what the radio heard. To read it: R");
                    } else {
                        r.put(b": ");
                        r.num(self.unread(u, i).count() as u32);
                        r.put(b" new");
                    }
                }
                None => {
                    r.put(b"There is no such room.");
                }
            }
        } else if is(b"D") && alone {
            // Only says which: deleting takes the number
            let last = self.messages.iter().filter(|m| m.id > 0 && m.from == me && !is_locked(m.room)).max_by_key(|m| m.id).copied();
            match last {
                Some(m) => {
                    r.put(b"Your last one. To delete it: D ");
                    r.num(m.id);
                    r.put(b"\n");
                    self.show(&m, now, disk, r);
                }
                None => {
                    r.put(b"You haven't written anything.");
                }
            }
        } else if let Some(id) = id.filter(|_| is(b"D")) {
            let m = self.numbered(id).copied();
            match m.filter(|m| m.from == me || (m.room == MAIL && m.to == me) || self.is_waiting(m, me) || (!is_letter(m.room) && level >= ADMIN)) {
                Some(m) if self.erase(&m, disk) => r.put(b"Deleted."),
                _ => r.put(b"You can't delete that."),
            };
        } else if is(b"W") && alone {
            r.put(self.name(u));
            r.put(b" in ");
            r.put(self.room_name(room));
        } else if level >= ADMIN && is(b"P") && alone {
            r.put(b"Waiting:");
            for i in 0..self.user_count {
                if self.users.get(i as usize).is_some_and(|u| u.level == WAITING) && r.n < PART - 13 {
                    r.put(b" ");
                    r.put(self.name(i));
                }
            }
        } else if self.hall() && level >= ADMIN && is(b"ADD") && (one || self.is_level(arg) || self.has_name(arg)) {
            self.add(arg, level, disk, r);
        } else if self.hall() && level >= ADMIN && one && (is(b"BAN") || is(b"UNBAN")) {
            self.ban(arg, is(b"BAN"), level, disk, r);
        } else if self.hall() && level >= ADMIN && is(b"USERS") && (alone || id.is_some()) {
            self.list(id.unwrap_or(1), level, r);
        } else if self.hall() && is(b"LINK") && (alone || (level >= SYSOP && one && self.find(arg).is_some())) {
            self.give_code(self.find(arg).unwrap_or(me), u, r);
        } else if self.hall() && is(b"LINK") && number(word(arg).1).is_some_and(|n| n >= 100_000) {
            r.put(b"This radio has an account already. The code is for the other one.");
        } else if self.hall() && is(b"UNLINK") && (alone || id.is_some_and(|n| n as usize <= RADIOS)) {
            self.unlink(u, id, disk, r);
        } else if self.hall() && level >= SYSOP && is(b"NEWROOM") {
            self.new_room(arg, disk, r);
        } else if one && ((level >= ADMIN && (is(b"V") || is(b"BAN"))) || (level >= SYSOP && is(b".A"))) {
            match self.find(arg) {
                Some(p) if self.rank(p) < level => {
                    self.promote(p, if is(b"V") { MEMBER } else if is(b".A") { ADMIN } else { BANNED }, disk);
                    r.put(b"Done.");
                }
                _ => {
                    r.put(b"You can't do that.");
                }
            }
        } else if level >= SYSOP && self.hall() && is(b"U") && (alone || id.is_some_and(|n| n > 9)) {
            // "U 2" is something people write. No list starts that early
            self.list(id.unwrap_or(1), level, r);
        } else if level >= SYSOP && self.hall() && is(b".S") && one {
            match self.find(arg).and_then(|p| self.users.get(p as usize).map(|x| (p, *x))) {
                Some((_, x)) if x.trusted() => {
                    r.put(b"That account stays anyway.");
                }
                Some((p, x)) if x.level > BANNED && self.save(disk, b'F', &[&[p, (x.flags ^ STICKY) & !WARNED]]) => {
                    r.put(self.name(p));
                    r.put(if x.is(STICKY) { b" goes after 60 days without use." } else { b" stays for good. Again to undo." });
                }
                _ => {
                    r.put(b"You can't do that.");
                }
            }
        } else if level >= SYSOP && self.hall() && is(b".U") && one {
            let done = self.find(arg).is_some_and(|p| self.adopt(p, disk));
            r.put(if done { b"Done." } else { b"You can't do that." });
        } else if level >= SYSOP && self.hall() && is(b".P") {
            let done = (1..=15).contains(&arg.len()) && self.close(named, arg, disk);
            r.put(if done { b"Done. Only users see it." } else { b".P <name>: private room, 1-15 letters" });
        } else if level >= SYSOP && is(b".AD") && alone {
            self.todo |= ADVERT;
            r.put(b"Announced to the network.");
        } else if level >= SYSOP && UPDATES && self.can_update && is(b".UP") && alone {
            // The answer comes once the network is open
            self.updater = self.users.get(u as usize).map_or([0; 32], |u| u.key);
            self.update = true;
        } else if level >= SYSOP && is(b".C") {
            let done = named.is_none() && (1..=15).contains(&arg.len()) && self.open(arg, disk);
            r.put(if done { b"Done." } else { b".C <name>: new, 1-15 letters" });
        } else if let Some(who) = self.not_for(level, verb, arg) {
            // Not a post either. After a restart, this may well be the sysop
            r.put(b"Only ");
            r.put(who);
            r.put(b" can do that. If that's you, log in with the admin password first.");
        } else if (alone && (is(b"H") || is(b"HELP") || is(b"?") || is(b"!") || is(b"E") || is(b"P") || is(b"U") || is(b"USERS") || is(b"NEWROOM") || is(b".AD") || is(b".UP") || is(b"ADD") || is(b"BAN") || is(b"UNBAN")))
            || (one && (is(b"V") || is(b"BAN") || is(b"UNBAN") || is(b".A") || is(b".S") || is(b".U") || is(b"REGISTER")))
            || is(b".C")
            || is(b".P")
        {
            // Also for what only admins may do: that isn't meant as a post
            if self.hall() {
                self.help(u, level, r);
                return (0, 0);
            }
            r.put(b"Just write: all members can read it. M <name> <text> is private. M mail, N new, R [id] back, K rooms, C <n> enter, D [id] delete, W me, MESH, PING");
            if level >= ADMIN {
                r.put(b", P waiting, V|BAN <name>");
            }
            if level >= SYSOP {
                r.put(b", .A <name> admin, .C <name> new room, .AD announce");
                if UPDATES && self.can_update {
                    r.put(b", .UP update");
                }
            }
        } else if self.is_log(room) {
            r.put(b"Not sent: this room is only for reading. K lists the others.");
        } else if let Some(id) = self.keep(u, room, NOBODY, text, now, disk) {
            // Where people log in, the app shows that it arrived. That will do
            if !self.hall() {
                r.put(b"Posted #");
                r.num(id);
            }
        } else {
            r.put(b"That could not be kept. Please try again later.");
        }
        (0, 0)
    }

    /// Who may do this, if it looks like a command for somebody with more rights. "Add"
    /// and "link" are also words that people write, so then the name has to be one.
    fn not_for(&self, level: u8, verb: &[u8], arg: &[u8]) -> Option<&'static [u8]> {
        let is = |w: &[u8]| verb.eq_ignore_ascii_case(w);
        let one = !arg.is_empty() && !arg.contains(&b' ');
        let somebody = one && self.find(arg).is_some();
        if !self.hall() {
            None
        } else if level < ADMIN && ((is(b"ADD") && (somebody || self.is_level(arg) || self.has_name(arg)))
            || (one && (is(b"BAN") || is(b"UNBAN")))
            || (is(b"USERS") && (arg.is_empty() || number(arg).is_some())))
        {
            Some(b"an admin")
        } else if level < SYSOP && ((is(b"NEWROOM") && (one || word(arg).1.eq_ignore_ascii_case(b"private"))) || (is(b"LINK") && somebody)) {
            Some(b"the sysop")
        } else {
            None
        }
    }

    /// Where messages come by themselves there isn't much to know.
    fn help(&self, u: u8, level: u8, r: &mut Answer) {
        r.put(b"Available cmds: M, R, D, ");
        let theirs = |i: &u8| *i != MAIL && !self.room_name(*i).is_empty() && self.may_see(u, *i);
        if (0..ROOMS as u8).filter(theirs).count() > 1 {
            r.put(b"K, C, ");
        }
        r.put(b"PING, MESH");
        if level >= ADMIN {
            r.put(b", ADD, BAN, UNBAN, USERS");
        }
        if level >= SYSOP {
            r.put(b", NEWROOM");
        }
        r.put(b". Type H cmd to learn more, like H M");
    }

    /// Another level for somebody, who then isn't left standing in a room that
    /// isn't theirs any more.
    fn promote(&mut self, p: u8, to: u8, disk: &mut impl Disk) -> bool {
        self.settle(p, disk);
        if !self.save(disk, b'L', &[&[p, to]]) {
            return false;
        }
        self.go_home(p);
        true
    }

    /// "anna admin": a name, and what this person should be.
    fn is_level(&self, arg: &[u8]) -> bool {
        let (_, what) = word(arg);
        [&b"guest"[..], b"permguest", b"user", b"admin"].iter().any(|w| what.eq_ignore_ascii_case(w))
    }

    /// "anna admni": two words, and the first is somebody here. That isn't a post.
    fn has_name(&self, arg: &[u8]) -> bool {
        let (name, rest) = word(arg);
        !rest.contains(&b' ') && self.find(name).is_some()
    }

    fn nobody(name: &[u8], r: &mut Answer) {
        // It may have been meant as a post
        r.put(b"Not sent: nobody here is called ");
        r.put(name);
        r.put(b".");
    }

    /// Let somebody in, or change what they are. It says what it did, or why not.
    fn add(&mut self, arg: &[u8], by: u8, disk: &mut impl Disk, r: &mut Answer) {
        let (name, what) = word(arg);
        let Some((p, x)) = self.find(name).and_then(|p| self.users.get(p as usize).map(|x| (p, *x))) else {
            return Self::nobody(name, r);
        };
        let is = |w: &[u8]| what.eq_ignore_ascii_case(w);
        let guest = what.is_empty() || is(b"guest");
        r.put(self.name(p));
        if x.level == BANNED {
            r.put(b" is banned. First: UNBAN ");
            r.put(self.name(p));
            return;
        } else if what.is_empty() && x.level >= MEMBER {
            r.put(b" is in already.");
            return;
        } else if self.rank(p) >= by || (by < SYSOP && !(guest && x.level == WAITING)) {
            r.put(b" stays as before: only the sysop can change that.");
            return;
        } else if !guest && !self.is_level(arg) {
            r.put(b" stays as before. After the name: guest, permguest, user or admin.");
            return;
        }
        let admin = is(b"admin");
        let flags = if admin || is(b"user") { USER } else if is(b"permguest") { STICKY } else { 0 };
        let ok = if flags == USER {
            // As a user first: they get what is new in private rooms, not all of it
            (x.is(USER) || self.adopt(p, disk)) && self.promote(p, if admin { ADMIN } else { MEMBER }, disk)
        } else {
            // Their 60 days start now, however long ago they were here
            self.save(disk, b'D', &[&[p], &self.quarter.to_le_bytes()])
                && self.save(disk, b'F', &[&[p, flags]])
                && self.promote(p, MEMBER, disk)
        };
        // Being told is what they waited for
        if ok && x.level == WAITING {
            let mut hello = Buf::<PART>::new();
            hello.put(match flags {
                _ if admin => b"You're in as an admin. ",
                USER => b"You're in as a user. ",
                STICKY => b"You're in as a permguest: your account stays. ",
                _ => &b"You're in as a guest. "[..],
            });
            hello.put(WRITE);
            self.reply(&x.key, hello.get(), About { user: p, ..ANSWER });
        }
        r.put(match (ok, flags) {
            (false, _) => b" stays as before: that could not be kept. Please try again later.",
            _ if admin => b" is an admin now.",
            (_, USER) => b" is a user now.",
            (_, STICKY) => b" is a permguest now: a guest whose account stays.",
            _ => &b" is a guest now, and can read and write."[..],
        });
    }

    fn ban(&mut self, name: &[u8], ban: bool, by: u8, disk: &mut impl Disk, r: &mut Answer) {
        let Some((p, level)) = self.find(name).map(|p| (p, self.rank(p))) else {
            return Self::nobody(name, r);
        };
        r.put(self.name(p));
        r.put(match (ban, level) {
            (_, l) if l >= by => b" stays as before: you can't ban them.",
            (true, BANNED) => b" is banned already.",
            (false, l) if l != BANNED => b" isn't banned.",
            _ if !self.promote(p, if ban { BANNED } else { MEMBER }, disk) => b" stays as before: that could not be kept. Please try again later.",
            (true, _) => b" is banned.",
            _ => &b" can read and write again."[..],
        });
    }

    // One account, several radios

    /// Whatever is random: the more, the harder it is to guess a code.
    pub fn mix(&mut self, noise: &[u8]) {
        let mut all = Buf::<96>::new();
        all.put(&self.noise);
        all.put(noise.get(..noise.len().min(64)).unwrap_or(&[]));
        self.noise = sync::sha256(&[all.get()]);
    }

    /// A code with which one more radio gets this account, and which ones it has.
    fn give_code(&mut self, account: u8, by: u8, r: &mut Answer) {
        let most = if self.trusted(account) { RADIOS } else { GUEST_RADIOS };
        let count = self.radios(account).count();
        if self.users.get(account as usize).is_none_or(|x| x.level < MEMBER) {
            r.put(b"This account isn't in use.");
            return;
        }
        if count < most {
            // Nobody can tell the next one from this one, or the other way round
            let mut all = Buf::<40>::new();
            all.put(&self.noise);
            all.put(&self.seed.to_le_bytes());
            let code = u32at(&sync::sha256(&[all.get()]), 0) % 900_000 + 100_000;
            self.mix(b"next");
            let (minute, id) = (self.minute, account + 1);
            let same = self.codes.iter().position(|c| c.0 == id);
            let oldest = (0..CODES).min_by_key(|i| self.codes.get(*i).map_or(0, |c| c.2)).unwrap_or(0);
            if let Some(c) = self.codes.get_mut(same.unwrap_or(oldest)) {
                *c = (id, code, minute + CODE_TIME, 0);
            }
            r.put(b"On the other radio, log in here and write within 10 minutes: LINK ");
            r.put(self.name(account));
            r.put(b" ");
            r.num(code);
        } else {
            r.put(b"No more radios: ");
            r.num(most as u32);
            r.put(b" at most.");
        }
        if count > 1 || self.main(by) != account {
            r.put(b"\nRadios now:");
            for (n, u) in (1..).zip(self.radios(account)) {
                r.put(if n > 1 { b", " } else { b" " });
                r.num(n);
                r.put(b" ");
                for b in self.users.get(u as usize).and_then(|x| x.key.get(..4)).unwrap_or(&[]) {
                    r.hex(*b);
                }
                if u == by {
                    r.put(b" (this one)");
                }
            }
            if count > 1 && self.main(by) == account {
                r.put(b"\nIf you lost radio ");
                let example = if by == account { 2 } else { 1 };
                r.num(example);
                r.put(b": UNLINK ");
                r.num(example);
            }
        }
    }

    /// "anna 482177" from a radio without an account.
    fn link(&mut self, key: &[u8; 32], arg: &[u8], disk: &mut impl Disk, r: &mut Answer) {
        let (name, code) = word(arg);
        let account = self.find(name).filter(|a| self.users.get(*a as usize).is_some_and(|x| x.level >= MEMBER));
        let minute = self.minute;
        let slot = account.and_then(|a| self.codes.iter_mut().find(|c| c.0 == a + 1 && c.2 > minute));
        let right = slot.is_some_and(|c| {
            let right = number(code) == Some(c.1);
            c.3 += 1;
            // It works once, and nobody can try all of them
            if right || c.3 >= CODE_TRIES {
                *c = (0, 0, 0, 0);
            }
            right
        });
        let Some(account) = account.filter(|_| right) else {
            r.put(b"That code is wrong or too old. For a new one, write LINK on the radio that has the account.");
            return;
        };
        let most = if self.trusted(account) { RADIOS } else { GUEST_RADIOS };
        // What none of the others got yet comes here too, and a few recent posts
        let mark = |u: u8| self.marks.get(u as usize).and_then(|m| m.get(MAIL as usize)).copied().unwrap_or(0);
        let mail = self.radios(account).map(mark).max().unwrap_or(0);
        let posts = self.last_id.saturating_sub(RECENT);
        let old = (0..self.user_count).find(|i| self.unused(*i, false) && self.users.get(*i as usize).is_some_and(|u| u.key == *key));
        let place = old.unwrap_or_else(|| self.free_place());
        let there = self.radios(account).count();
        let record: [&[u8]; 4] = [&[place, account], key, &mail.to_le_bytes(), &posts.to_le_bytes()];
        if there >= most || place as usize >= USERS || !self.save(disk, b'A', &record) {
            r.put(b"Sorry, no space for another radio.");
            return;
        }
        let owner = self.held_owner;
        if let Some(u) = self.users.get_mut(place as usize) {
            u.clash = false;
            u.own(owner);
        }
        self.enter(place, self.home(place));
        r.put(b"Welcome! This radio belongs to ");
        r.put(self.name(account));
        r.put(b" now. ");
        r.put(WRITE);
        // Whoever lost a radio, or told somebody the code, has to hear about it. There has
        // to be space left for the answer
        for u in 0..self.user_count {
            if u != place && self.main(u) == account && self.waiting as usize + 8 <= QUEUE {
                let to = self.users.get(u as usize).map_or([0; 32], |x| x.key);
                self.reply(&to, b"One more radio has your account now. If that isn't yours, write LINK: it says how to remove it.", About { user: u, ..ANSWER });
            }
        }
    }

    /// This radio leaves its account, or the one with this number on the list.
    fn unlink(&mut self, by: u8, number: Option<u32>, disk: &mut impl Disk, r: &mut Answer) {
        let account = self.main(by);
        let which = match number {
            Some(n) => (n as usize).checked_sub(1).and_then(|n| self.radios(account).nth(n)),
            None => Some(by),
        };
        let other = self.radios(account).nth(1);
        let (Some(which), Some(other)) = (which, other) else {
            r.put(if other.is_some() { b"There is no radio with that number. LINK lists them." } else { b"Your account has only this radio." });
            return;
        };
        // The first one is the account itself. Then the next one gets its place
        let done = if which == account { self.save(disk, b'C', &[&[account, other]]) } else { self.save(disk, b'F', &[&[which, GONE]]) };
        if !done {
            r.put(b"That could not be kept. Please try again later.");
            return;
        }
        if which == account {
            let here = self.here.get(other as usize).copied().unwrap_or(0);
            if let Some(h) = self.here.get_mut(account as usize) {
                *h = here;
            }
            let retry = self.retry.get(other as usize).copied().unwrap_or_default();
            if let (Some(f), Some(r)) = (self.failed.get_mut(account as usize), self.retry.get_mut(account as usize)) {
                (*f, *r) = (0, retry);
            }
        }
        // What is on its way to one of them says nothing about the other
        for q in self.queue.iter_mut().filter(|q| q.user == which || q.user == other) {
            (q.user, q.read) = (NOBODY, 0);
        }
        self.void_codes(account);
        self.fresh = true;
        r.put(if which == by { b"Done. This radio has no account here any more." } else { b"Done. That radio doesn't have your account any more." });
    }

    /// "garden", or "family private".
    fn new_room(&mut self, arg: &[u8], disk: &mut impl Disk, r: &mut Answer) {
        let last = arg.iter().rposition(|c| *c == b' ').and_then(|at| arg.split_at_checked(at));
        let private = last.map(|(name, w)| (name.trim_ascii(), w.trim_ascii())).filter(|(_, w)| w.eq_ignore_ascii_case(b"private"));
        let name = private.map_or(arg, |(name, _)| name);
        let there = (0..ROOMS as u8).find(|i| self.room_name(*i).eq_ignore_ascii_case(name));
        if name.is_empty() || name.eq_ignore_ascii_case(b"private") {
            r.put(b"Write NEWROOM and a name, like NEWROOM garden. For a room that only users see: NEWROOM garden private");
        } else if name.len() > 15 {
            r.put(b"That name is too long: at most 15 letters.");
        } else if there.is_some_and(|i| i <= MAIL || private.is_none() || self.is_closed(i) || self.is_log(i)) {
            r.put(b"There is a room with that name already.");
        } else if if private.is_some() { self.close(there, name, disk) } else { self.open(name, disk) } {
            r.put(b"Room ");
            r.put(name);
            r.put(if private.is_some() { b" is there, only for users." } else { b" is there, for everybody." });
        } else {
            r.put(b"There is no space for another room.");
        }
    }

    /// Make a room for everybody.
    fn open(&mut self, name: &[u8], disk: &mut impl Disk) -> bool {
        let Some(i) = (MAIL + 1..ROOMS as u8).find(|i| self.room_name(*i).is_empty()) else { return false };
        // The power may have failed while this one was becoming private
        (!(self.is_closed(i) || self.is_log(i)) || self.save(disk, b'K', &[&[i, 0]])) && self.save(disk, b'R', &[&[i], name])
    }

    /// Who is waiting, and then everybody else, from this number on and as many as
    /// fit. Admins see those they can do something about.
    fn list(&self, first: u32, by: u8, r: &mut Answer) {
        let all = || self.users.iter().enumerate().take(self.user_count as usize).filter(|(_, u)| !u.is(GONE) && u.of == 0);
        let waiting = all().filter(|(_, u)| u.level == WAITING);
        let others = all().filter(|(_, u)| u.level != WAITING && (by >= SYSOP || u.level == BANNED));
        for (n, (i, u)) in (1..).zip(waiting.chain(others)).skip(first.saturating_sub(1) as usize) {
            if r.n + 48 > REPLY {
                r.put(b"More: USERS ");
                r.num(n);
                return;
            }
            r.put(self.name(i as u8));
            r.put(match u.level {
                SYSOP => b" sysop",
                BANNED => b" banned",
                WAITING => b" waiting",
                ADMIN => b" admin",
                _ if u.is(USER) => b" user",
                _ if u.is(STICKY) => b" permguest",
                _ => &b" guest"[..],
            });
            r.put(b", ");
            r.num(self.quarter.wrapping_sub(u.used) as u32 / 4);
            r.put(b"d\n");
        }
        if r.n == 0 {
            r.put(b"Nobody to show.");
        }
    }

    fn mail(&mut self, u: u8, arg: &[u8], now: Now, disk: &mut impl Disk, r: &mut Answer) {
        let (name, text) = word(arg);
        let Some(to) = self.find(name) else {
            r.put(b"Not sent: nobody here has that name.");
            return;
        };
        if text.is_empty() {
            r.put(b"Not sent: write M, the name and your text.");
        } else if let Some(why) = self.mail_full(u, to) {
            r.put(why);
        } else if self.keep(u, MAIL, to, text, now, disk).is_some() {
            r.put(b"Kept for ");
            r.put(self.name(to));
            r.put(b".");
        } else {
            r.put(b"That could not be kept. Please try again later.");
        }
    }

    /// New mail, or if there is none, the latest again.
    fn read_mail(&self, u: u8, now: Now, disk: &mut impl Disk, r: &mut Answer) -> u32 {
        let count = self.mails_to(self.main(u));
        if count >= MAILBOX - 30 {
            r.put(b"Mailbox nearly full: ");
            r.num(count as u32);
            r.put(b" of ");
            r.num(MAILBOX as u32);
            r.put(b". To delete one: D and its number\n");
        }
        if self.unread(u, MAIL).next().is_some() {
            return self.read_new(u, MAIL, now, disk, r);
        }
        r.put(b"No new mail.\n");
        self.look_back(u, MAIL, u32::MAX, now, disk, r);
        0
    }

    /// Adds the last few messages up to this one, as many as fit.
    fn look_back(&self, u: u8, room: u8, from: u32, now: Now, disk: &mut impl Disk, r: &mut Answer) {
        let start = r.n;
        let count = self.in_room(u, room).filter(|m| m.id <= from).count();
        for n in (1..=4).rev() {
            r.n = start;
            let mut last = self.in_room(u, room).filter(|m| m.id <= from).skip(count.saturating_sub(n));
            if last.all(|m| self.show(m, now, disk, r)) {
                break;
            }
        }
        if count == 0 && room != MAIL {
            r.put(b"No messages here.");
        }
    }

    fn enter(&mut self, u: u8, room: u8) {
        if let Some(u) = self.users.get_mut(u as usize) {
            u.room = room;
        }
    }

    fn read_new(&self, u: u8, room: u8, now: Now, disk: &mut impl Disk, r: &mut Answer) -> u32 {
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
            r.put(if self.hall() { b" more: M" } else { b" more: N" });
        }
        last
    }

    /// Returns the number of the new message.
    fn keep(&mut self, u: u8, room: u8, to: u8, text: &[u8], now: Now, disk: &mut impl Disk) -> Option<u32> {
        let (u, id) = (self.main(u), self.last_id + 1);
        let kept = !text.is_empty() && self.save(disk, b'P', &[&id.to_le_bytes(), &[room, u, to], &now.unix.to_le_bytes(), text]);
        self.fresh |= kept && self.hall();
        if LINKS && kept {
            self.posted = self.posted.wrapping_add(1);
        }
        kept.then_some(id)
    }

    /// Overwrites the text in the log, so deleted means gone, unless a file system
    /// below keeps old bytes.
    fn erase(&mut self, m: &Message, disk: &mut impl Disk) -> bool {
        if LINKS && m.from == HEARD {
            let mut rec = [0u8; 260];
            disk.read(m.at, &mut rec);
            let body = rec.get(3..).and_then(|b| b.get(..m.len as usize)).unwrap_or(&[]);
            let print = sync::fingerprint(u32at(body, 7), body.get(11..).unwrap_or(&[]));
            if !self.save(disk, b'Z', &[&u32at(body, 7).to_le_bytes(), &print]) {
                return false;
            }
        }
        // An older copy of what nobody can read may stay until the chip is swept anyway: doing
        // that at once can take seconds, and the radio hears nothing meanwhile
        self.save(disk, b'X', &[&m.id.to_le_bytes()]) && wipe(disk, m.at) && (is_locked(m.room) || disk.forget())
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
        if let Some(r) = m.recent.get_mut(m.next as usize % 64) {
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

    fn summary(&self, now: Now, r: &mut Answer) {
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
