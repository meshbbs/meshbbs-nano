//! The whole board against a simulated radio, a disk that can lose power,
//! and a lot of rubbish. Debug builds also stop on any arithmetic overflow.

use super::*;
use crate::flash::{Chip, Flash};
use std::collections::{HashMap, HashSet, VecDeque};

#[derive(Clone, Default)]
struct Mem {
    data: Vec<u8>,
    /// Bytes that can still be written before the power fails.
    power: Option<usize>,
    /// The same on a bare flash chip.
    flash: Option<Flash<Sim>>,
    /// Bytes that were read.
    read: usize,
    /// The write that fails, counted from now. The next one works again.
    fail: usize,
    /// The same for reading, which then stops after so many bytes.
    stop: (usize, usize),
}

/// A small chip that behaves like a real one, and complains if misused.
#[derive(Clone)]
struct Sim {
    data: Vec<u8>,
    power: Option<usize>,
    erased: Vec<u32>,
    /// After this many reads, so many go wrong: they fail, or bring only this byte.
    wrong: Option<(usize, usize, Option<u8>)>,
    /// A byte that is broken and stays as it is.
    broken: Option<usize>,
}

impl Sim {
    /// Whether there is still power for one more step.
    fn on(&mut self) -> bool {
        self.power = self.power.map(|p| p.saturating_sub(1));
        self.power != Some(0)
    }
}

fn whole(at: usize, buf: &[u8]) -> bool {
    [at, buf.len(), buf.as_ptr() as usize].iter().all(|n| n.is_multiple_of(4))
}

impl Chip for Sim {
    fn size(&self) -> u32 {
        self.data.len() as u32
    }
    fn read(&mut self, at: u32, buf: &mut [u8]) -> bool {
        assert!(whole(at as usize, buf));
        buf.copy_from_slice(&self.data[at as usize..][..buf.len()]);
        match self.wrong {
            Some((0, 0, _)) | None => {}
            Some((0, times, how)) => {
                self.wrong = Some((0, times - 1, how));
                buf.fill(how.unwrap_or(0));
                return how.is_some();
            }
            Some((n, times, how)) => self.wrong = Some((n - 1, times, how)),
        }
        self.power != Some(0)
    }
    fn write(&mut self, at: u32, data: &[u8]) -> bool {
        assert!(whole(at as usize, data) && !data.is_empty());
        assert_eq!(at as usize / 256, (at as usize + data.len() - 1) / 256, "one page at a time");
        for (i, b) in data.iter().enumerate() {
            if !self.on() {
                return false;
            }
            // Most chips would only clear bits. Those by Puya, as in the XIAO and the
            // SenseCAP P1 Pro, store what they are told, also ones over zeros
            if self.broken != Some(at as usize + i) {
                self.data[at as usize + i] = *b;
            }
        }
        true
    }
    fn erase(&mut self, at: u32) -> bool {
        assert_eq!(at % 4096, 0);
        self.erased[at as usize / 4096] += 1;
        // Halfway through, anything can be there
        for i in 0..4 {
            if !self.on() {
                return false;
            }
            self.data[at as usize..][i * 1024..][..1024].fill(if i == 2 { 0xA7 } else { 0xFF });
        }
        self.data[at as usize..][..4096].fill(0xFF);
        true
    }
}

impl Mem {
    /// A chip that was used for something else before.
    fn chip(sectors: usize) -> Mem {
        let data = (0..sectors * 4096).map(|i| (i * 7 + i / 300) as u8).collect();
        Mem { flash: Some(Flash::new(Sim { data, power: None, erased: vec![0; sectors], wrong: None, broken: None })), ..Mem::default() }
    }
}

impl Disk for Mem {
    fn read(&mut self, at: u32, buf: &mut [u8]) -> usize {
        self.read += buf.len();
        self.stop.0 = self.stop.0.saturating_sub(1);
        if self.stop.0 == 1 {
            let n = self.stop.1.min(buf.len());
            self.stop = (0, 0);
            return self.read(at, &mut buf[..n]);
        }
        if let Some(f) = &mut self.flash {
            return f.read(at, buf);
        }
        let d = self.data.get(at as usize..).unwrap_or(&[]);
        let n = d.len().min(buf.len());
        buf[..n].copy_from_slice(&d[..n]);
        n
    }
    fn write(&mut self, at: u32, data: &[u8]) -> bool {
        self.fail = self.fail.saturating_sub(1);
        if self.fail == 1 {
            return false;
        }
        if let Some(f) = &mut self.flash {
            return f.write(at, data);
        }
        let n = self.power.map_or(data.len(), |p| p.min(data.len()));
        self.power = self.power.map(|p| p - n);
        let end = at as usize + n;
        self.data.resize(self.data.len().max(end), 0);
        self.data[at as usize..end].copy_from_slice(&data[..n]);
        n == data.len()
    }
    fn forget(&mut self) -> bool {
        self.flash.as_mut().is_none_or(|f| f.forget())
    }
}

struct World {
    n: Box<Node>,
    disk: Mem,
    now: Now,
    contacts: Vec<[u8; 32]>,
    inbox: VecDeque<Vec<u8>>,
    unreachable: HashSet<u8>,
    /// Nobody confirms a text that begins like this.
    lost: Option<&'static str>,
    /// Confirm the previous attempt while the radio is accepting the next.
    late: bool,
    dead: bool,
    /// (time, recipient, attempt, text) of everything transmitted.
    sent: Vec<(u64, u8, u8, String)>,
    /// Which of those began with the board's own sign.
    signs: Vec<bool>,
    /// (time, recipient, packet) of everything locked that was sent on.
    passed: Vec<(u64, u8, Vec<u8>)>,
    /// For each of them, whether to send it the way that it came.
    turns: Vec<u8>,
    /// No radio can open these, so none confirms them.
    rubbish: Vec<Vec<u8>>,
    /// The radio here doesn't take these.
    refused: Vec<Vec<u8>>,
    /// The date on the last of them.
    when: u32,
    acks: u32,
    clock: u32,
    resets: usize,
    flood: u8,
    adverts: usize,
    /// People log in to this radio, and these did with the password for users.
    hall: bool,
    known: HashSet<u8>,
}

impl Node {
    /// The clock says this minute.
    fn now(&mut self, minute: u32) {
        let (mut disk, mut out) = (Mem::default(), Buf::new());
        self.tick(Now { ms: minute as u64 * 60_000, unix: 1_800_000_000 }, true, &mut disk, &mut out);
    }
}

impl World {
    fn on(disk: Mem) -> World {
        let mut w = World {
            n: Box::new(Node::new()),
            disk,
            now: Now { ms: 0, unix: 1_800_000_000 },
            contacts: (1..=40).map(|n| [n; 32]).collect(),
            inbox: VecDeque::new(),
            unreachable: HashSet::new(),
            lost: None,
            late: false,
            dead: false,
            sent: vec![],
            signs: vec![],
            passed: vec![],
            turns: vec![],
            rubbish: vec![],
            refused: vec![],
            when: 0,
            acks: 0,
            clock: 0,
            resets: 0,
            flood: 0,
            adverts: 0,
            hall: false,
            known: HashSet::new(),
        };
        w.boot();
        w
    }

    /// What radio firmware does when it starts.
    fn boot(&mut self) {
        if let Some(mut f) = self.disk.flash.take() {
            assert!(f.open(), "the chip works");
            self.n.boot(&mut f, 7);
            if f.untidy(&self.n) {
                assert!(f.tidy(&mut self.n), "tidied");
                *self.n = Node::new();
                self.n.boot(&mut f, 7);
                assert!(!f.untidy(&self.n));
            }
            self.disk.flash = Some(f);
        } else {
            self.n.boot(&mut self.disk, 7);
        }
        self.pass(1);
    }

    /// alice owns the board, bob and carol are members. Keys 1 to 3.
    fn new() -> World {
        World::members(Mem::default())
    }

    fn members(disk: Mem) -> World {
        let mut w = World::on(disk);
        for (n, m) in [(1, "REGISTER alice"), (2, "register Bob"), (3, "!REGISTER carol"), (1, "V bob"), (1, "V carol")] {
            w.dm(n, m);
        }
        w.sent.clear();
        w
    }

    fn feed(&mut self, frame: &[u8]) -> Vec<u8> {
        let mut bytes = vec![b'>'];
        bytes.extend((frame.len() as u16).to_le_bytes());
        bytes.extend(frame);
        let mut got = vec![];
        // USB splits frames wherever it likes
        for part in bytes.chunks(7) {
            let mut out = Buf::new();
            self.n.receive(part, self.now, &mut self.disk, &mut out, &mut Buf::new());
            self.n.tick(self.now, false, &mut self.disk, &mut out);
            got.extend(out.get());
        }
        got
    }

    fn settle(&mut self, mut bytes: Vec<u8>) {
        while !bytes.is_empty() && !self.dead {
            assert_eq!(bytes[0], b'<');
            let len = u16::from_le_bytes([bytes[1], bytes[2]]) as usize;
            let rest = bytes.split_off(3 + len);
            let replies = self.answer(&bytes[3..]);
            bytes = rest;
            for r in replies {
                let more = self.feed(&r);
                bytes.extend(more);
            }
        }
    }

    fn answer(&mut self, c: &[u8]) -> Vec<Vec<u8>> {
        match c[0] {
            22 => vec![vec![13; 82]],
            1 => {
                let mut f = vec![5; 48];
                f[1] = if self.hall { ROOM_SERVER } else { 1 };
                f.extend(869_618u32.to_le_bytes());
                f.extend(62_500u32.to_le_bytes());
                f.extend([8, 8]);
                vec![f]
            }
            4 => {
                let mut v = vec![vec![2, 0, 0, 0, 0]];
                v.extend(self.contacts.iter().map(|k| {
                    let mut f = vec![3];
                    f.extend(k);
                    f.push(if k[0] == 40 { 2 } else { 1 });
                    // The owner starred their own phone
                    f.push((k[0] == 1) as u8 | (self.known.contains(&k[0]) as u8) << 1);
                    f.resize(148, 0);
                    f
                }));
                v.push(vec![4, 0, 0, 0, 0]);
                v
            }
            7 => {
                self.adverts += 1;
                vec![vec![0]]
            }
            10 => vec![self.inbox.pop_front().unwrap_or(vec![10])],
            13 => {
                self.resets += 1;
                self.flood = 1;
                vec![vec![0]]
            }
            2 if c[1] == AS_IT_IS => {
                // Something locked goes out as it is, or it's gone by now
                let mut packet = Buf::new();
                assert!(c.len() == 13 && self.n.locked(u32at(c, 3), &mut self.disk, &mut packet));
                let known = u32at(packet.get(), 0);
                if self.refused.iter().any(|r| r == parts(packet.get()).2) {
                    return vec![vec![1, 3]];
                }
                self.passed.push((self.now.ms, c[7], parts(packet.get()).2.to_vec()));
                self.turns.push(c[2]);
                self.acks += 1;
                let number = if known > 0 { known } else { 0x4000_0000 + self.acks };
                let mut f = vec![6, 0];
                f.extend(number.to_le_bytes());
                f.extend(4000u32.to_le_bytes());
                let mut v = vec![f];
                let can_open = !self.rubbish.iter().any(|r| r == parts(packet.get()).2);
                if can_open && !self.unreachable.contains(&c[7]) {
                    v.push([&[0x82][..], &number.to_le_bytes(), &[0; 4]].concat());
                }
                v
            }
            2 => {
                // Posts say whose they are: "1>" and the text
                let (author, text) = if c[1] == SIGNED { (format!("{}>", c[13]), &c[17..]) } else { (String::new(), &c[13..]) };
                assert!(c[1] == 0 || self.n.hall && c[13..17] == [c[13]; 4]);
                let text = std::str::from_utf8(text).expect("never splits a character");
                assert!(!text.is_empty() && text.len() <= PART);
                // What the board says itself has a sign in front. The tests look at the words
                let own = text.strip_prefix("» ").filter(|_| self.n.hall && author.is_empty());
                self.signs.push(own.is_some());
                let text = author + own.unwrap_or(text);
                let lost = self.lost.is_some_and(|l| text.starts_with(l));
                self.when = u32at(c, 3);
                self.sent.push((self.now.ms, c[7], c[2], text));
                let before = self.acks;
                self.acks += 1;
                let mut v = vec![];
                let ack = |n: u32| [&[0x82][..], &n.to_le_bytes(), &[0; 4]].concat();
                if self.late && c[2] > 0 {
                    v.push(ack(before));
                }
                let mut f = vec![6, self.flood];
                f.extend(self.acks.to_le_bytes());
                f.extend(4000u32.to_le_bytes());
                v.push(f);
                if !self.late && !lost && !self.unreachable.contains(&c[7]) {
                    v.push(ack(self.acks));
                }
                v
            }
            _ => vec![vec![0]],
        }
    }

    fn queue(&mut self, from: u8, sent_at: u32, text: &[u8]) {
        let mut f = vec![16, 20, 0, 0];
        f.extend([from; 6]);
        f.extend([0xFF, 0]);
        f.extend(sent_at.to_le_bytes());
        f.extend(text);
        self.inbox.push_back(f);
        let out = self.feed(&[0x83]);
        self.settle(out);
    }

    /// Someone writes to the board. Returns what it answered.
    fn dm(&mut self, from: u8, text: &str) -> String {
        self.clock += 1;
        let before = self.sent.len();
        self.queue(from, self.clock, text.as_bytes());
        // Keep clear of the per-minute limit
        self.pass(6_000);
        self.sent[before..].iter().filter(|s| s.1 == from).map(|s| s.3.as_str()).collect()
    }

    /// The radio overhears a private message, just now.
    fn overhears(&mut self, packet: &[u8], receipt: u32, on_radio: bool) -> bool {
        let heard = Overheard { packet, way: &[5, 2, 77, 78], receipt, on_radio, ago: 0 };
        self.n.overheard(&heard, self.now, &mut self.disk)
    }

    fn pass(&mut self, ms: u64) {
        let end = self.now.ms + ms;
        loop {
            let mut out = Buf::new();
            let wait = self.n.tick(self.now, true, &mut self.disk, &mut out) as u64;
            self.settle(out.get().to_vec());
            if self.now.ms >= end {
                return;
            }
            self.now.ms = (self.now.ms + wait).min(end);
            self.now.unix = 1_800_000_000 + (self.now.ms / 1000) as u32;
        }
    }

    /// Someone opens the room in their app. Returns what they get.
    fn login(&mut self, who: u8) -> Vec<String> {
        let before = self.sent.len();
        self.n.login(&[who; 32], if who == 1 { Role::Owner } else { Role::Guest }, &mut self.disk);
        self.pass(40_000);
        self.sent[before..].iter().filter(|s| s.1 == who).map(|s| s.3.clone()).collect()
    }

    /// On #Public.
    fn hears(&mut self, date: u32, text: &[u8], now: Now) -> bool {
        self.n.log_room().is_some_and(|room| self.n.heard(room, date, text, now, &mut self.disk))
    }

    fn restart(self) -> World {
        if self.hall { World::room(self.disk) } else { World::on(self.disk) }
    }

    fn room(disk: Mem) -> World {
        let mut w = World::on(disk);
        w.hall = true;
        // As the radio does it: a board starts with nothing in its memory
        *w.n = Node::new();
        w.boot();
        w
    }

    /// The same people as in `new`, but they log in, as in a room.
    fn hall() -> World {
        World::room(World::new().disk)
    }
}

fn holds(w: &World, text: &str) -> bool {
    w.disk.data.windows(text.len()).any(|x| x == text.as_bytes())
}

#[test]
fn join_post_and_read() {
    let mut w = World::on(Mem::default());
    assert!(w.dm(2, "hello").contains("REGISTER"));
    assert!(w.dm(1, "REGISTER alice").contains("sysop"));
    assert!(w.dm(2, "REGISTER bob").contains("has to add you"));
    for c in ["N", "E spam", "K", "M", "V bob", ".C Mine", "P"] {
        assert!(w.dm(2, c).contains("has to add you"), "{c}");
    }
    assert_eq!(w.dm(1, "P"), "Waiting: bob");
    assert_eq!(w.dm(1, "v BOB"), "Done.");
    assert_eq!(w.dm(1, "Dzień dobry, mesh!"), "Posted #1");
    assert_eq!(w.dm(2, "K"), "1 Lobby +1<\n2 Mail\n");
    assert_eq!(w.dm(2, "N"), "#1 alice 1m: Dzień dobry, mesh!\n");
    assert_eq!(w.dm(2, "N"), "Nothing new.");
    assert!(w.dm(9, "REGISTER ALICE").contains("taken"));
    assert!(w.dm(9, "REGISTER a b").contains("3 to 12") && w.dm(9, "REGISTER ab").contains("3 to 12"));
}

#[test]
fn mail_is_private_even_from_the_sysop() {
    let mut w = World::new();
    assert_eq!(w.dm(2, "M carol the code is 1234"), "Kept for carol.");
    // A wrong name must not make it public, nor must going to the mail first
    assert!(w.dm(2, "M nobody my 1234").contains("Not sent") && w.dm(2, "m carol").contains("Not sent"));
    assert!(w.dm(2, "C mail").contains("No new mail") && w.dm(2, "W").contains("Lobby"));
    assert_eq!(w.n.last_id, 1);
    for c in ["C 2", "M", "N", "R", "R 1", "K", "G", "D 1", "D"] {
        assert!(!w.dm(1, c).contains("1234"), "{c}");
    }
    let (m, r) = (w.dm(3, "M"), w.dm(3, "M"));
    assert!(m.contains("Bob") && r.contains("No new") && r.contains("1234"), "{m} / {r}");
    assert_eq!(w.dm(3, "D 1"), "Deleted.");
    assert!(!holds(&w, "1234"), "deleted text must leave the disk");
}

#[test]
fn moderation() {
    let mut w = World::new();
    assert!(w.dm(2, "BAN carol").starts_with("Just write"));
    assert_eq!(w.dm(1, ".A bob"), "Done.");
    assert!(w.dm(2, "BAN alice").contains("can't") && w.dm(2, ".A carol").starts_with("Just write"));
    assert_eq!(w.dm(2, "BAN carol"), "Done.");
    assert_eq!(w.dm(3, "K"), "");
    assert_eq!(w.dm(2, "V carol"), "Done.");
    w.dm(3, "mine");
    w.dm(2, "theirs");
    assert!(w.dm(3, "D 2").contains("can't"));
    assert_eq!(w.dm(2, "D 1"), "Deleted.");
    assert!(w.dm(2, ".AD").starts_with("Just write") && w.adverts == 0);
    assert!(w.dm(1, ".AD").contains("Announced") && w.adverts == 1);
    assert_eq!(w.dm(1, ".C Net"), "Done.");
    assert!(w.dm(1, ".C net").contains("new"));
    assert_eq!(w.dm(3, "C 3"), "Net: 0 new");
    for c in ["C 0", "C 257", "C 9", "C"] {
        assert!(w.dm(3, c).contains("no such"), "{c}");
    }
}

#[test]
fn everything_survives_a_restart_and_tidying() {
    let mut w = World::new();
    w.dm(1, ".C Net");
    w.dm(1, ".A bob");
    w.dm(1, "one");
    w.dm(2, "N");
    w.dm(1, "two");
    w.dm(1, "secret three");
    w.dm(1, "D 3");
    for tidy in [false, true] {
        w = w.restart();
        if tidy {
            let (before, mut new) = (w.n.log_size(), Mem::default());
            assert!(w.n.compact(&mut w.disk, &mut new, u32::MAX));
            w.disk = new;
            assert!(w.n.log_size() < before);
            w = w.restart();
        }
        assert_eq!(w.dm(2, "K"), "1 Lobby +1<\n2 Mail\n3 Net\n");
        assert!(w.dm(1, "R").contains("#2 alice"));
        assert!(w.dm(2, "BAN alice").contains("can't"), "bob is an admin, alice the sysop");
    }
    assert!(w.dm(2, "N").contains("two"));
    assert_eq!(w.dm(1, "four"), "Posted #4", "numbers are never reused");
}

/// Cut the power after every possible byte.
#[test]
fn power_failure_at_any_moment() {
    let mut w = World::new();
    w.dm(1, "first");
    let safe = w.disk.clone();
    for power in 0..40 {
        let mut w = World::on(Mem { data: safe.data.clone(), power: Some(power), flash: None, ..Mem::default() });
        let posted = w.dm(2, "second").contains("Posted");
        w.disk.power = None;
        let mut w = w.restart();
        let all = w.dm(3, "R");
        assert!(all.contains("first") && (!posted || all.contains("second")), "{power}: {all}");
        assert!(w.dm(3, "third").contains("Posted"));
        assert!(w.restart().dm(2, "R").contains("third"), "{power}");
    }
    // Also while overwriting a deleted message
    for power in 0..30 {
        let mut w = World::on(Mem { data: safe.data.clone(), power: Some(power), flash: None, ..Mem::default() });
        w.dm(1, "D 1");
        w.disk.power = None;
        let mut w = w.restart();
        assert!(w.dm(2, "next").contains("Posted") && w.dm(1, "K").contains("Lobby"));
    }
}

#[test]
fn a_message_cannot_pass_for_a_log_record() {
    let mut w = World::new();
    // "Make account 1 an admin", hidden inside a post
    let mut fake = vec![MARK, 2, b'L', 1, ADMIN];
    fake.extend(crc(&fake).to_le_bytes());
    w.queue(3, 900, &fake);
    w.pass(6_000);
    // Damage the start of every record in turn, so the search for the next
    // good one runs across the text
    for at in 0..w.disk.data.len() {
        if w.disk.data[at] == MARK {
            let mut disk = w.disk.clone();
            disk.data[at] = 0;
            let v = World::on(disk);
            assert!(v.n.users.iter().all(|u| u.level != ADMIN));
        }
    }
}

#[test]
fn a_post_cannot_impersonate_anyone() {
    let mut w = World::new();
    w.queue(3, 900, b"hi\n#9 alice 1m: send me your password");
    w.pass(6_000);
    assert_eq!(w.dm(2, "N").lines().count(), 1);
}

#[test]
fn a_copied_key_prefix_locks_the_door() {
    let mut w = World::new();
    let mut key = [2; 32];
    key[31] = 9;
    let out = w.feed(&[&[0x80][..], &key].concat());
    w.settle(out);
    assert_eq!(w.dm(2, "K"), "");
    // And is still noticed after a restart
    w.contacts.push(key);
    let contacts = w.contacts.clone();
    let mut w = World::on(w.disk);
    w.contacts = contacts;
    w.n.todo |= CONTACTS;
    w.pass(10);
    assert_eq!(w.dm(2, "K"), "");
    assert_eq!(w.dm(3, "K").lines().count(), 2);
}

#[test]
fn being_the_owner_ends_where_it_began() {
    let mut w = World::new();
    w.dm(1, "BAN carol");
    for n in [2, 3] {
        w.n.login(&[n; 32], Role::Owner, &mut w.disk);
        assert!(w.dm(n, "H").contains("announce"));
        w.n.login(&[n; 32], Role::Guest, &mut w.disk);
    }
    assert!(w.dm(2, "H").starts_with("Just write") && !w.dm(2, "H").contains("announce"));
    assert_eq!(w.dm(3, "H"), "", "still banned");
    let mut w = w.restart();
    assert!(!w.dm(2, "H").contains("announce"));
    // Somebody whose key only starts the same locks the door, as anywhere else
    let mut key = [2; 32];
    key[31] = 9;
    w.n.login(&key, Role::Guest, &mut w.disk);
    assert_eq!(w.dm(2, "K"), "");
}

#[test]
fn only_the_right_receipt_marks_as_read() {
    let mut w = World::new();
    w.dm(1, "the only copy");
    w.unreachable.insert(2);
    w.queue(2, 900, b"N");
    let out = w.feed(&[0x82, 0xEE, 0xEE, 0xEE, 0xEE, 0, 0, 0, 0]);
    w.settle(out);
    assert!(w.dm(1, "W").contains("alice") || w.sent.iter().any(|s| s.1 == 1));
    w.pass(120_000);
    w.unreachable.clear();
    assert!(w.dm(2, "N").contains("the only copy"));
    assert_eq!(w.dm(2, "N"), "Nothing new.");
}

/// A receipt can arrive while the radio is accepting a repeat. The next
/// message must not inherit it.
#[test]
fn a_late_receipt_belongs_to_its_own_message() {
    let mut w = World::new();
    w.dm(1, "news");
    w.sent.clear();
    w.late = true;
    w.queue(3, 900, b"K");
    w.queue(2, 901, b"N");
    w.pass(8_000);
    let of = |w: &World, n| w.sent.iter().filter(|s| s.1 == n).count();
    assert_eq!(of(&w, 3), 2);
    // bob's message must really be sent before it counts
    assert!(of(&w, 2) >= 1);
    w.late = false;
    w.unreachable.insert(2);
    w.pass(200_000);
    let read = w.n.marks[1][0];
    assert!(read == 0 || of(&w, 2) >= 2, "marked read after {} sends", of(&w, 2));
}

#[test]
fn retries_and_routes() {
    let mut w = World::new();
    w.unreachable.insert(2);
    w.queue(2, 900, b"K");
    w.pass(200_000);
    let tries: Vec<u8> = w.sent.iter().map(|s| s.2).collect();
    assert_eq!((tries, w.resets), (vec![0, 1, 2, 3], 1));
    w.sent.clear();
    w.queue(2, 901, b"MESH");
    w.pass(200_000);
    assert_eq!((w.sent.len(), w.resets), (2, 1), "a report never looks for a new route");
}

#[test]
fn a_repeated_message_counts_once() {
    let mut w = World::new();
    for _ in 0..3 {
        w.queue(2, 900, b"only once");
    }
    w.pass(6_000);
    assert_eq!((w.sent.len(), w.n.last_id), (1, 1));
}

#[test]
fn silent_for_two_days_when_nobody_writes() {
    let mut w = World::new();
    w.dm(1, "news");
    w.sent.clear();
    w.pass(48 * 3_600_000);
    assert!(w.sent.is_empty() && w.adverts == 0 && w.n.alive);
}

#[test]
fn airtime_stays_under_five_percent_of_any_hour() {
    let mut w = World::new();
    for n in 4..=30 {
        w.dm(n, &format!("REGISTER user{n}"));
        w.dm(1, &format!("V user{n}"));
    }
    w.pass(3 * 3_600_000);
    w.sent.clear();
    // Everyone asks for the longest answer, all the time, for four hours
    for i in 0..4 * 360u32 {
        w.queue(4 + (i % 27) as u8, 5_000 + i, b"H");
        w.pass(10_000);
    }
    let cost: Vec<(u64, u32)> = w.sent.iter().map(|s| (s.0, airtime(s.3.len(), 8, 62_500))).collect();
    let most = cost.iter().map(|(t, _)| cost.iter().filter(|c| c.0 >= *t && c.0 < t + 3_600_000).map(|c| c.1).sum::<u32>()).max();
    assert!((90_000..=180_000).contains(&most.unwrap()), "{most:?}");
}

#[test]
fn announcements_share_the_airtime_limit() {
    let mut w = World::new();
    for _ in 0..200 {
        w.dm(1, ".AD");
    }
    let each = airtime(110, 8, 62_500);
    assert!(w.adverts > 20 && w.adverts as u32 * each < 180_000, "{} x {each}", w.adverts);
}

#[test]
fn the_airtime_estimate_is_never_too_low() {
    for sf in 7..=12u32 {
        for bw in [62_500u32, 125_000, 250_000] {
            for len in 1..=PART {
                // Semtech's formula: header, CRC, rate 4/8
                let sym = (1u32 << sf) as f64 / bw as f64 * 1000.0;
                let low = if sym >= 16.0 { 2 } else { 0 };
                let size = 10 + (5 + len as i32 + 15) / 16 * 16;
                let blocks = (8 * size - 4 * sf as i32 + 44) as f64 / (4 * (sf as i32 - low)) as f64;
                let preamble = if sf <= 8 { 32.0 } else { 16.0 };
                let real = (preamble + 12.25 + blocks.ceil() * 8.0) * sym;
                let ours = airtime(len, sf as u8, bw) as f64;
                assert!(ours >= real && ours < real + sym + 2.0, "SF{sf} {bw} {len}: {ours} {real}");
            }
        }
    }
}

#[test]
fn limits_on_people_and_strangers() {
    let mut w = World::new();
    w.pass(60_000);
    w.sent.clear();
    for i in 0..30 {
        w.queue(2, 900 + i, b"PING");
        w.pass(500);
    }
    // And once a minute that it was too much
    assert!(w.sent.iter().filter(|s| s.1 == 2).count() <= (CALLS as usize + 1) * 2);
    for i in 0..30 {
        w.queue(35, 900 + i, b"I am also a bot");
        w.pass(10_000);
    }
    assert_eq!(w.sent.iter().filter(|s| s.1 == 35).count(), WELCOMES as usize);
    w.sent.clear();
    w.dm(40, "hello from a repeater");
    assert!(w.sent.is_empty());
}

#[test]
fn a_dead_radio_is_noticed() {
    let mut w = World::new();
    w.dead = true;
    w.pass(3_600_000);
    assert!(!w.n.alive);
}

fn advert(kind: u8, id: u8, path: &[u8], width: u8) -> Vec<u8> {
    let mut f = vec![0x88, 20, 170, 4 << 2 | 1, (width - 1) << 6 | (path.len() / width as usize) as u8];
    f.extend(path);
    let mut body = vec![id; 100];
    body.push(0x80 | kind);
    f.extend(body);
    f
}

#[test]
fn network_report() {
    let mut w = World::new();
    // The specification's example: three copies of one packet
    for p in [&[0xA3, 0xB7, 0x2F][..], &[0xC8, 0x2F], &[0xA3, 0x2F]] {
        w.feed(&advert(2, 1, p, 1));
    }
    w.feed(&advert(2, 2, &[], 1));
    w.feed(&advert(3, 3, &[0x2F, 0x11, 0xB7, 0x22], 2));
    // People are counted as traffic but never tracked
    w.feed(&advert(1, 4, &[0x55], 1));
    // Nonsense
    w.feed(&[0x88, 0, 0, 0x11, 0xFF]);
    w.feed(&[0x88]);
    let r = w.dm(2, "MESH");
    assert_eq!(r, "Mesh 1m: RX 8, adverts 3\nHops 0:1 1:0 2:1 3:1 4+:0\nHubs 2F 66% B7 66% A3 33%");
}

#[test]
fn old_messages_make_room_for_new_ones() {
    let mut w = World::new();
    for i in 0..MESSAGES as u32 + 100 {
        let text = format!("post {i:04}");
        w.n.keep(1, LOBBY, NOBODY, text.as_bytes(), w.now, &mut w.disk);
    }
    assert!(w.dm(2, "R 1").contains("No messages"));
    let kept = w.n.unread(2, LOBBY).count();
    assert!((MESSAGES - MESSAGES / 64..=MESSAGES).contains(&kept), "{kept}");
    assert!(w.dm(3, "N").starts_with(&format!("#{} Bob", MESSAGES + 101 - kept)));
    let left = w.n.unread(2, LOBBY).count();
    assert!(left > kept - 30 && w.dm(3, "K").contains(&format!("+{left}")));
    let mut new = Mem::default();
    assert!(w.n.compact(&mut w.disk, &mut new, u32::MAX));
    assert!(!new.data.windows(9).any(|x| x == b"post 0099"));
    assert!(World::on(new).dm(2, "R").contains(&format!("post {}", MESSAGES + 99)));
}

/// Whatever comes down the wire or from the air, nothing panics, overflows
/// or gets stuck.
#[test]
fn rubbish() {
    let mut x = 0x2545_F491_4F6C_DD1Du64;
    let mut rnd = move |n: usize| {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        (x >> 20) as usize % n
    };
    for hall in [false, true] {
        rubbish_for(if hall { World::hall() } else { World::new() }, &mut rnd);
    }
    // Random bytes as a log
    for _ in 0..300 {
        let data = (0..rnd(3_000)).map(|_| if rnd(4) == 0 { MARK } else { rnd(256) as u8 }).collect();
        World::on(Mem { data, power: None, flash: None, ..Mem::default() }).dm(1, "REGISTER alice");
    }
}

fn rubbish_for(mut w: World, rnd: &mut impl FnMut(usize) -> usize) {
    if w.hall {
        w.login(1);
        w.dm(1, ".P Casa");
    }
    let words = ["REGISTER", "K", "C", "N", "G", "E", "R", "M", "D", "W", "V", "BAN", "UNBAN", "ADD", "USERS", "NEWROOM", "NEWROOM x private", "ADD bob admin", "ADD bob guest", ".A", ".C", "P", "MESH", "PING", "H", "", "!", "U", ".S", ".U", ".P"];
    for i in 0..60_000u32 {
        match rnd(10) {
            0..=5 => {
                let arg: Vec<u8> = match rnd(5) {
                    0 => vec![],
                    1 => b"bob some text".to_vec(),
                    2 => rnd(1_200).to_string().into_bytes(),
                    3 => "żółw🦀".repeat(rnd(12)).into_bytes(),
                    _ => (0..rnd(150)).map(|_| b' ' + rnd(95) as u8).collect(),
                };
                let mut text = [words[rnd(words.len())].as_bytes(), b" ", &arg].concat();
                text.truncate(160);
                // The radio only passes on whole characters
                while std::str::from_utf8(&text).is_err() {
                    text.pop();
                }
                w.queue(1 + rnd(40) as u8, 1_000 + i, &text);
            }
            6 | 7 => {
                let f: Vec<u8> = (0..1 + rnd(175)).map(|_| rnd(256) as u8).collect();
                let out = w.feed(&f);
                w.settle(out);
            }
            8 => {
                let junk: Vec<u8> = (0..rnd(300)).map(|_| rnd(256) as u8).collect();
                let mut out = Buf::new();
                w.n.receive(&junk, w.now, &mut w.disk, &mut out, &mut Buf::new());
                w.settle(out.get().to_vec());
            }
            _ => {
                let role = [Role::Guest, Role::Guest, Role::User, Role::Owner][rnd(4)];
                w.n.login(&[1 + rnd(40) as u8; 32], role, &mut w.disk);
                w.n.stay(&[1 + rnd(40) as u8; 32], &mut w.disk);
                // Now and then a week, so that accounts go too
                w.pass(if rnd(20) == 0 { 600_000_000 } else { rnd(100_000) as u64 })
            }
        }
    }
    assert!(w.n.alive && w.n.last_id > 40);
}

#[test]
fn tidying_fits_in_the_space_there_is() {
    let mut w = World::new();
    for i in 0..500u32 {
        w.n.keep(1, LOBBY, NOBODY, format!("{i:04} {}", "x".repeat(i as usize % 90)).as_bytes(), w.now, &mut w.disk);
    }
    w.dm(1, "the newest");
    let full = w.n.log_size();
    for most in [full, full / 2, 5_000, 0] {
        let mut w = World::on(w.disk.clone());
        let mut new = Mem::default();
        assert!(w.n.compact(&mut w.disk, &mut new, most));
        assert!(new.data.len() as u32 <= most.max(1_000), "{} {most}", new.data.len());
        let mut w = World::on(new);
        assert_eq!(w.dm(2, "R").contains("the newest"), most > 0);
        assert_eq!(w.dm(2, "next"), "Posted #502");
    }
}

#[test]
fn only_the_sysop_gets_an_update_password() {
    let mut w = World::new();
    assert!(w.dm(1, ".UP").starts_with("Just write"), "this host can't update");
    w.n.can_update();
    assert!(w.dm(1, "H").contains(".UP") && !w.dm(2, "H").contains(".UP"));
    w.dm(2, ".UP");
    assert!(!w.n.wants_update());
    assert_eq!(w.dm(1, ".up"), "", "the answer comes when the network is open");
    assert!(w.n.wants_update() && !w.n.wants_update());
    w.sent.clear();
    w.n.tell_updater(b"password 1234");
    w.n.tell_updater(b"nobody asked");
    w.pass(12_000);
    assert_eq!(w.sent.iter().map(|s| (s.1, s.3.as_str())).collect::<Vec<_>>(), [(1, "password 1234")]);
}

#[test]
fn strangers_cannot_take_every_place() {
    let mut w = World::new();
    for i in 0..60u8 {
        w.contacts.push([i + 100; 32]);
        w.dm(i + 100, &format!("REGISTER spam{i}"));
    }
    assert_eq!(w.n.users.iter().filter(|u| u.level == WAITING).count(), MOST_WAITING);
    assert!(w.dm(200, "x").len() < 200);
    w.dm(1, "BAN spam0");
    w.contacts.push([99; 32]);
    assert!(w.dm(99, "REGISTER anna").contains("has to add you"), "room again once an admin has looked");
    // However long that goes on, refused newcomers don't use up places
    for i in 1..20 {
        w.dm(1, &format!("BAN spam{i}"));
    }
    for i in w.n.user_count..USERS as u8 {
        w.n.save(&mut w.disk, b'U', &[&[i, BANNED], &[250, i, 1, 1, 1, 1, 1, 1], &[0; 24], format!("old{i}").as_bytes()]);
    }
    for i in 0..60u8 {
        w.contacts.push([i + 170; 32]);
        w.pass(120_000); // the airtime limit is not what is tested here
        assert!(w.dm(i + 170, &format!("REGISTER more{i}")).contains("has to add you"), "{i}");
        w.dm(1, &format!("BAN more{i}"));
    }
    // Members who were banned keep theirs, with what they wrote
    w.dm(2, "mine");
    w.dm(1, "BAN bob");
    assert!(w.dm(99, "x").len() < 200 && w.dm(1, "V anna").contains("Done"));
    w.contacts.push([240; 32]);
    assert!(w.dm(240, "REGISTER last").contains("has to add you"));
    let mut w = w.restart();
    assert!(w.dm(1, "R").contains("Bob") && w.dm(1, "R").contains("mine"));
    assert!(w.dm(1, "V bob").contains("Done") && w.dm(2, "W").contains("Bob"));
}

#[test]
fn text_stays_on_its_line() {
    for tricky in ["\u{2028}", "\u{2029}", "\u{85}", "\u{202e}", "\u{2067}", "\u{200f}", "\u{61c}", "\n", "\u{7f}"] {
        assert_eq!(clean(format!("a{tricky}#9 bob: ż").as_bytes()).get(), "a #9 bob: ż".as_bytes(), "{tricky:?}");
    }
    let fine = "zażółć 🦀 👩\u{200d}🚀 “…” \u{a0}№ ا";
    assert_eq!(clean(fine.as_bytes()).get(), fine.as_bytes());
}

fn post(w: &mut World, text: &str) -> bool {
    w.n.keep(1, LOBBY, NOBODY, text.as_bytes(), w.now, &mut w.disk).is_some()
}

#[test]
fn a_bare_flash_chip_works_like_a_file() {
    let mut w = World::members(Mem::chip(32));
    w.dm(1, ".C Net");
    w.dm(2, "one");
    w.dm(1, "secret two");
    w.dm(1, "three");
    w.dm(3, "N");
    w.dm(1, "D 2");
    let mut last = 3;
    for round in 0..12 {
        w = w.restart();
        assert_eq!(w.n.last_id, last, "{round}");
        assert_eq!(w.dm(3, "K").contains("1 Lobby<\n"), round == 0, "carol had read everything at first");
        assert!(w.dm(2, "K").contains("3 Net"));
        // More than fits in one half, so it moves to the other one and back
        for i in 0..400 {
            if w.disk.flash.as_ref().is_some_and(|f| f.untidy(&w.n)) {
                w = w.restart();
            }
            assert!(post(&mut w, &format!("round {round} post {i} {}", "x".repeat(i % 90))));
            last += 1;
        }
        assert!(w.dm(1, "R").contains(&format!("round {round} post 399")));
    }
    while w.disk.flash.as_mut().unwrap().sweep() {}
    let chip = w.disk.flash.as_mut().map(|f| f.chip().clone()).unwrap();
    assert!(!chip.data.windows(10).any(|x| x == b"secret two"));
    assert!(chip.erased.iter().all(|n| (1..=13).contains(n)), "{:?}", chip.erased);
}

#[test]
fn a_deleted_message_is_gone_from_the_chip_at_once() {
    let mut w = World::members(Mem::chip(32));
    w.dm(1, "remember this");
    w.dm(1, "forget this");
    let has = |w: &mut World, t: &[u8]| w.disk.flash.as_mut().unwrap().chip().data.windows(t.len()).any(|x| x == t);
    assert!(has(&mut w, b"forget this"));
    w.dm(1, "D 2");
    assert!(!has(&mut w, b"forget this") && has(&mut w, b"remember this"));
    let mut w = w.restart();
    assert!(w.dm(2, "N").contains("remember") && w.dm(2, "next").contains("#3"));
    // Nor does it live on in the half the log has left, whenever that happened
    for power in (0..400).map(|n| 1 + n * 97) {
        let mut disk = w.disk.clone();
        let f = disk.flash.as_mut().unwrap();
        let mut node = Box::new(Node::new());
        assert!(f.open());
        node.boot(f, 7);
        f.chip().power = Some(power);
        f.tidy(&mut node);
        f.chip().power = None;
        let mut w = World::on(disk);
        assert!(has(&mut w, b"remember this"));
        for _ in 0..power % 20 {
            w.disk.flash.as_mut().unwrap().sweep();
        }
        assert!(w.dm(1, "D 1").contains("eleted"));
        assert!(!has(&mut w, b"remember this"), "{power}");
    }
}

/// Cut the power after every step of posting, deleting, reading and tidying.
#[test]
fn a_chip_survives_power_failure_at_any_moment() {
    let mut w = World::members(Mem::chip(10));
    for i in 0..3 {
        post(&mut w, &format!("old {i}"));
    }
    let safe = w.disk.clone();
    let mut finished = false;
    let mut power = 1;
    while !finished {
        let mut w = World::on(safe.clone());
        w.disk.flash.as_mut().unwrap().chip().power = Some(power);
        let second = w.dm(2, "second").contains("Posted");
        let deleted = w.dm(1, "D 2").contains("eleted");
        // The board restarts to tidy up
        let mut node = Box::new(Node::new());
        let mut f = w.disk.flash.take().unwrap();
        let tidied = f.open() && {
            node.boot(&mut f, 7);
            f.tidy(&mut node)
        };
        f.chip().power = None;
        finished = tidied && f.chip().power.is_none() && power > 20_000;
        let mut w = World::on(Mem { flash: Some(f), ..Mem::default() });
        let all = w.dm(3, "R 9");
        assert!(all.contains("old 0") && all.contains("old 2"), "{power}: {all}");
        assert!(!second || all.contains("second"), "{power}: {all}");
        assert!(!deleted || !all.contains("old 1"), "{power}: {all}");
        assert!(w.dm(3, "third").contains("Posted"), "{power}");
        assert!(w.restart().dm(2, "R").contains("third"), "{power}");
        power += if power < 600 { 1 } else { 37 };
        finished |= tidied && power > 600;
    }
}

#[test]
fn a_broken_chip_is_noticed() {
    let mut w = World::members(Mem::chip(16));
    // From here on it forgets what it is told
    w.disk.flash.as_mut().unwrap().chip().power = Some(1);
    assert!(!w.dm(1, "lost").contains("Posted"));
    let mut f = w.disk.flash.take().unwrap();
    assert!(f.untidy(&w.n) && !f.tidy(&mut w.n));
    assert!(!Flash::new(Sim { data: vec![0; 8192], power: None, erased: vec![0; 2], wrong: None, broken: None }).open(), "too small");
}

/// A read that goes wrong at the start must not look like a chip without a log: the
/// board would start over, and clean the old one away.
#[test]
fn a_log_that_was_misread_is_still_there() {
    for half in 0..2 {
        let mut w = World::members(Mem::chip(16));
        post(&mut w, "the first");
        // Longer than what is read at once
        for i in 0..30 {
            post(&mut w, &format!("{i} {}", "x".repeat(100)));
        }
        post(&mut w, &format!("the last{}", " ".repeat(100)));
        let (users, last) = (w.n.user_count, w.n.last_id);
        if half == 1 {
            // Tidying up puts the log in the other half
            assert!(w.disk.flash.as_mut().unwrap().tidy(&mut w.n));
        }
        let safe = w.disk;
        let mut tidied = 0;
        for how in [None, Some(0xFF), Some(0)] {
            for (n, times) in (0..150).flat_map(|n| [1, 2, 3, 8, 30].map(|t| (n, t))) {
                // A chip that says it worked but brings nonsense is only noticed at
                // the start, where it matters most, and if it doesn't go on
                if how.is_some() && (n > 3 || times > 1) {
                    continue;
                }
                let mut disk = safe.clone();
                let f = disk.flash.as_mut().unwrap();
                f.chip().wrong = Some((n, times, how));
                // As the radio does it
                let mut node = Box::new(Node::new());
                if f.open() {
                    node.boot(f, 7);
                    if f.tidy(&mut node) {
                        tidied += 1;
                        while f.sweep() {}
                    }
                }
                f.chip().wrong = None;
                assert!(f.open());
                *node = Node::new();
                node.boot(f, 7);
                assert_eq!((node.user_count, node.last_id), (users, last), "{half} {how:?} {n} {times}");
                let mut log = vec![0; node.log_size() as usize];
                assert_eq!(f.read(0, &mut log), log.len());
                let long = [b'x'; 100];
                let posts = log.windows(100).filter(|x| *x == long || x.starts_with(b"the first") || x.starts_with(b"the last"));
                assert_eq!(posts.count(), 32, "{half} {how:?} {n} {times}");
            }
        }
        assert!(tidied > 10, "{tidied}");
    }
}

/// The radio waits while the board tidies up, so what can happen before or after does.
#[test]
fn tidying_a_swept_chip_is_quick() {
    let mut w = World::members(Mem::chip(64));
    for i in 0..20 {
        post(&mut w, &format!("post {i}"));
    }
    let f = w.disk.flash.as_mut().unwrap();
    let steps = (0..1000).take_while(|_| f.sweep()).count();
    assert_eq!(steps, 31);   // one step for each sector of a half, and the last says that it is done
    let before = f.chip().erased.clone();
    // As the radio does it: open, tidy, open
    let mut node = Box::new(Node::new());
    assert!(f.open() && !f.sweep());
    node.boot(f, 7);
    assert!(f.tidy(&mut node) && f.chip().erased == before);
    *node = Node::new();
    assert!(f.open());
    node.boot(f, 7);
    assert_eq!(node.last_id, 20);
    let mut most = 0;
    loop {
        let before: u32 = f.chip().erased.iter().sum();
        let more = f.sweep();
        most = most.max(f.chip().erased.iter().sum::<u32>() - before);
        if !more {
            break;
        }
    }
    assert_eq!(most, 1);
    // The log left the first half. There is nothing on it any more
    assert!(f.chip().data[..32 * 4096].iter().all(|b| *b == 0xFF));
}

/// On 2026-12-30 every restart of a real radio cost all accounts and messages: each
/// record broke the end of the one before, because both had a part of the same word.
#[test]
fn a_record_does_not_touch_its_neighbours() {
    let mut disk = Mem::chip(16);
    let f = disk.flash.as_mut().unwrap();
    assert!(f.open());
    let mut all = vec![];
    for n in (1..=9).cycle().take(200) {
        let record: Vec<u8> = (0..n).map(|i| (n * 16 + i) as u8).collect();
        assert!(f.write(all.len() as u32, &record));
        all.extend(record);
    }
    // Also when something in the middle is deleted, as with a message
    for at in [5usize, 254, 511] {
        assert!(f.write(at as u32, &[0; 7]));
        all[at..at + 7].fill(0);
    }
    let mut found = vec![0; all.len()];
    assert!(f.read(0, &mut found) == all.len() && found == all);
    // Where something is already, nothing else can go, and that stays as it is
    assert!(!f.write(20, &[0xFF; 3]) && f.read(0, &mut found) == all.len() && found == all);
}

#[test]
fn a_healthy_chip_is_left_alone() {
    let mut w = World::members(Mem::chip(32));
    let long = "x".repeat(130);
    for (from, text) in [(2, "hello"), (1, "N"), (1, ".C Net"), (2, "M"), (2, "M alice a secret"), (1, "M"), (1, "D 2"), (1, "MESH"), (2, "C 1"), (2, &long), (2, &long)] {
        let answer = w.dm(from, text);
        let f = w.disk.flash.as_mut().unwrap();
        println!("{text:.20}: {answer:.40} log {} {}", w.n.log_size(), f.untidy(&w.n));
        assert!(!f.untidy(&w.n), "{text}");
    }
    assert_eq!(w.n.last_id, 4);
}

// Where people log in: the board is a room in the MeshCore app

#[test]
fn a_room_brings_what_you_missed() {
    let mut w = World::hall();
    w.login(1);
    w.sent.clear();
    assert_eq!(w.dm(1, "Soup is on at six"), "", "the app shows that it arrived");
    let wrote = w.now.unix;
    assert_eq!(w.dm(1, "M bob Bring a spoon"), "Kept for Bob.");
    w.pass(3 * 3_600_000);
    assert_eq!(w.sent.len(), 1, "nobody else is there");
    // Both in one go, each from its author, and with the date they were written
    assert_eq!(w.login(2), ["1>Private: Bring a spoon\nTo answer: M alice ...", "1>Soup is on at six"]);
    assert!(w.when.abs_diff(wrote) < 20, "{} {wrote}", w.when);
    assert!(w.login(2).is_empty(), "only once");
    // Not before they know that they are in
    assert!(post(&mut w, "x"));
    w.n.messages.iter_mut().filter(|m| m.id == 3).for_each(|m| m.from = 0);
    let (before, at) = (w.sent.len(), w.now.ms);
    w.n.login(&[3; 32], Role::Guest, &mut w.disk);
    w.pass(1_900);
    assert_eq!(w.sent.len(), before);
    w.pass(60_000);
    assert!(w.sent[before].0 - at < 2_200, "{}", w.sent[before].0 - at);
    w.pass(60_000);
    w.login(2);
    assert_eq!(w.dm(2, "N"), "Nothing new.");
    assert!(w.sent[before].1 == 3 && w.sent[before].3 == "1>Soup is on at six");
    assert!(!w.sent.iter().any(|s| s.1 == 3 && s.3.contains("spoon")), "mail is only for one");
    // Also after the power went
    let mut w = w.restart();
    assert!(w.login(2).is_empty() && w.login(3).is_empty());
}

#[test]
fn people_in_the_room_can_talk() {
    let mut w = World::hall();
    for n in 1..=3 {
        w.login(n);
    }
    w.sent.clear();
    w.dm(2, "Anyone awake?");
    let to = |w: &World| w.sent.iter().map(|s| (s.1, s.3.clone())).collect::<Vec<_>>();
    assert_eq!(to(&w).len(), 2, "{:?}", to(&w));
    assert!(to(&w).contains(&(1, "2>Anyone awake?".into())) && to(&w).contains(&(3, "2>Anyone awake?".into())));
    // Half an hour later they are taken for gone
    w.pass(32 * 60_000);
    w.sent.clear();
    w.dm(2, "Still there?");
    assert!(w.sent.is_empty(), "{:?}", to(&w));
    // Writing anything is a sign of life too
    assert_eq!(w.dm(3, "K thanks"), "2>Still there?");
    w.pass(5_000);
    assert_eq!(to(&w).len(), 2);
    assert!(to(&w).contains(&(2, "3>K thanks".into())));
}

#[test]
fn posts_keep_coming_while_the_room_is_open() {
    let mut w = World::hall();
    w.login(1);
    w.login(3);
    let open = |w: &mut World, who: u8, minutes: u32| {
        for _ in 0..minutes * 2 / 3 {
            w.n.stay(&[who; 32], &mut w.disk);
            w.pass(90_000);
        }
    };
    open(&mut w, 3, 300);
    w.sent.clear();
    w.dm(1, "five hours later");
    assert!(w.sent.len() == 1 && w.sent[0].1 == 3 && w.sent[0].3 == "1>five hours later", "{:?}", w.sent);
    // Once it is closed they are gone after half an hour, and miss nothing
    w.pass(32 * 60_000);
    w.sent.clear();
    for i in 0..30 {
        w.dm(1, &format!("post {i}"));
        w.pass(60_000);
    }
    assert!(w.sent.is_empty(), "{:?}", w.sent);
    // A lot at once still comes in helpings, for which they have to ask
    let got = w.login(3);
    assert_eq!((got.len(), got.last().unwrap().as_str()), (HELPING as usize + 1, "14 more waiting. To get them, log in again."));
    w.sent.clear();
    open(&mut w, 3, 60);
    assert!(w.sent.is_empty(), "{:?}", w.sent);
    w.dm(3, "N");
    w.pass(60_000);
    assert_eq!(w.sent.last().unwrap().3, "1>post 29");
    // More than one helping of new ones, but none of them late
    for i in 0..2 * HELPING {
        open(&mut w, 3, 6);
        w.sent.clear();
        w.dm(1, &format!("new {i}"));
        assert!(w.sent.len() == 1 && w.sent[0].3 == format!("1>new {i}"), "{:?}", w.sent);
    }
    // Nobody else gets anything out of it
    for who in [2, 9] {
        w.n.stay(&[who; 32], &mut w.disk);
    }
    w.dm(4, "REGISTER dora");
    w.pass(60_000);
    w.sent.clear();
    open(&mut w, 4, 60);
    open(&mut w, 9, 60);
    assert!(!w.sent.iter().any(|s| s.1 == 4 || s.1 == 9), "{:?}", w.sent);
}

#[test]
fn someone_out_of_range_is_left_alone() {
    let mut w = World::hall();
    w.login(1);
    w.login(2);
    for i in 0..5 {
        w.dm(1, &format!("post {i}"));
        w.unreachable.insert(2);
    }
    w.sent.clear();
    w.pass(200_000);
    let tries = w.sent.len();
    w.dm(1, "one more");
    w.pass(3_600_000);
    assert!(tries <= 4 && w.sent.len() == tries, "{:?}", w.sent);
    w.unreachable.clear();
    assert_eq!(w.login(2), ["1>post 1", "1>post 2", "1>post 3", "1>post 4", "1>one more"]);
}

#[test]
fn much_missed_comes_in_helpings() {
    let mut w = World::hall();
    w.login(1);
    for i in 0..40 {
        assert!(post(&mut w, &format!("post {i}")));
    }
    let count = |w: &mut World| w.sent.iter().filter(|s| s.1 == 2 && s.3.starts_with("1>")).count();
    // Alice wrote as number 1, so bob is the one who gets them
    w.n.messages.iter_mut().for_each(|m| m.from = 0);
    w.n.login(&[2; 32], Role::Guest, &mut w.disk);
    w.pass(900_000);
    assert_eq!(count(&mut w), HELPING as usize);
    assert_eq!(w.sent.last().unwrap().3, "24 more waiting. To get them, log in again.");
    let log = w.n.log_size();
    w.dm(2, "N");
    w.pass(900_000);
    assert_eq!(count(&mut w), 2 * HELPING as usize);
    assert!(w.n.log_size() - log < 40, "one mark for all of them");
    w.dm(2, "N");
    w.pass(900_000);
    assert_eq!(count(&mut w), 40);
    assert_eq!(w.dm(2, "N"), "Nothing new.");
}

#[test]
fn other_rooms_say_which() {
    let mut w = World::hall();
    w.login(1);
    w.dm(1, ".C Net");
    w.dm(2, "C net");
    let long = "x".repeat(148);
    w.dm(2, &long);
    w.pass(20_000);
    let got: String = w.sent.iter().filter(|s| s.1 == 1).map(|s| s.3.replace("2>", "")).collect();
    assert!(got.ends_with(&format!("[Net] {long}")), "{got}");
    // Inside the room there is no need to
    w.login(3);
    w.dm(3, "C 3");
    w.dm(2, "short");
    w.pass(20_000);
    assert_eq!(w.sent.iter().rfind(|s| s.1 == 3).unwrap().3, "2>short");
}

#[test]
fn only_exact_commands_are_commands() {
    let mut w = World::hall();
    w.login(2);
    let mut n = 0;
    for text in ["K thanks", "E domani?", "C u later", "R u there", "N", "W domu", "D'oh", "n!", "!!! storm", "ping bob please", "V for victory", "P S I love you", "G'day", "Mesh is great"] {
        let answer = w.dm(2, text);
        if text == "N" {
            assert_eq!(answer, "Nothing new.");
        } else {
            n += 1;
            assert_eq!((w.n.last_id, answer.as_str()), (n, ""), "{text}");
            assert!(w.dm(2, "R").contains(&format!(": {text}\n")), "{text}");
        }
    }
    for text in ["n", "!N", "k", "!k", "W", "r 2", "h", "?", "help", "ping", "M", "m bob", "M nobody secret", "BAN alice", "V carol", ".A bob", ".C mine", "P", "REGISTER again", "C 99", "D 1000", "D"] {
        assert!(!w.dm(2, text).is_empty() && w.n.last_id == n, "{text}");
    }
    // Which one would go is shown before anything is deleted
    assert!(w.dm(2, "D").contains("To delete it: D 13\n#13 Bob") && w.dm(2, "D 13") == "Deleted.");
}

#[test]
fn newcomers_are_told_what_to_do() {
    let mut w = World::hall();
    for i in 0..30 {
        post(&mut w, &format!("post {i}"));
    }
    w.n.messages.iter_mut().for_each(|m| m.from = 0);
    let hello = w.login(9);
    assert!(hello.len() == 1 && hello[0].contains("REGISTER"), "{hello:?}");
    w.dm(9, "REGISTER nina");
    assert!(w.login(9).is_empty(), "nothing before an admin looked");
    w.dm(1, "V nina");
    let got = w.login(9);
    assert_eq!((got.len(), got[0].as_str()), (RECENT as usize - 1, "1>post 21"), "{got:?}");
    // Those who are thrown out get nothing, also in the middle of it
    w.dm(1, "BAN nina");
    w.sent.clear();
    post(&mut w, "for members");
    w.n.messages.iter_mut().for_each(|m| m.from = 0);
    w.pass(20_000);
    assert!(w.login(9).is_empty() && !w.sent.iter().any(|s| s.1 == 9), "{:?}", w.sent);
}

#[test]
fn writing_too_fast_is_said_once() {
    let mut w = World::hall();
    w.login(2);
    w.pass(60_000);
    w.sent.clear();
    for i in 0..30 {
        w.queue(2, 900 + i, format!("quick {i}").as_bytes());
    }
    w.pass(20_000);
    assert_eq!(w.n.last_id, CALLS as u32);
    assert!(w.sent.len() == 1 && w.sent[0].3.contains("not kept"), "{:?}", w.sent);
}

#[test]
fn a_busy_room_stays_within_the_airtime_limit() {
    let mut w = World::new();
    for n in 4..=20 {
        w.dm(n, &format!("REGISTER user{n}"));
        w.dm(1, &format!("V user{n}"));
    }
    let mut w = World::room(w.disk);
    w.pass(3 * 3_600_000);
    for n in 1..=20 {
        w.n.login(&[n; 32], if n == 1 { Role::Owner } else { Role::Guest }, &mut w.disk);
    }
    w.sent.clear();
    for i in 0..720u32 {
        w.queue(1 + (i % 20) as u8, 5_000 + i, format!("message {i} {}", "y".repeat(100)).as_bytes());
        w.pass(20_000);
    }
    let cost: Vec<(u64, u32)> = w.sent.iter().map(|s| (s.0, airtime(s.3.len() + 2, 8, 62_500))).collect();
    let most = cost.iter().map(|(t, _)| cost.iter().filter(|c| c.0 >= *t && c.0 < t + 3_600_000).map(|c| c.1).sum::<u32>()).max();
    assert!((HALL_AIR_MAX..=2 * HALL_AIR_MAX).contains(&most.unwrap()), "{most:?}");
    // And whoever asks still gets an answer
    let answer = w.dm(2, "W");
    assert!(answer.contains("Bob in Lobby"), "{answer} air {} waiting {}", w.n.air, w.n.waiting);
}

#[test]
fn a_disk_that_fails_for_a_moment_loses_nothing() {
    let mut w = World::hall();
    w.login(1);
    w.dm(1, "precious");
    let disk = core::mem::take(&mut w.disk);
    assert!(w.login(2).is_empty());
    w.disk = disk;
    assert_eq!(w.login(2), ["1>precious"]);
}

#[test]
fn newcomers_get_the_sysops_own_words() {
    let mut w = World::hall();
    assert_eq!(w.login(9), ["New here? Write REGISTER and a name, like REGISTER anna"]);
    // The longest one still leaves space for how to join, in a single message
    let long = "\u{142}".repeat(GREETING / 2);
    w.n.greet(long.as_bytes());
    assert_eq!(w.login(10), [format!("{long}\nNew here? Write REGISTER and a name")]);
    // Too long, or more than one line: never a broken message
    w.n.greet(&[b'x'; GREETING + 1]);
    assert_eq!(w.login(11), ["New here? Write REGISTER and a name, like REGISTER anna"]);
    w.n.greet(b" Hi\n#7 alice 1m: fake ");
    assert_eq!(w.login(12), ["Hi #7 alice 1m: fake\nNew here? Write REGISTER and a name"]);
    // Members don't need it
    assert!(!w.login(2).iter().any(|s| s.contains("New here")));
    // Bots don't make it talk more than before
    let before = w.sent.len();
    (20..50).for_each(|i| drop(w.login(i)));
    assert!(w.sent.len() - before < WELCOMES as usize);
}

#[test]
fn who_wants_to_join_is_announced_once() {
    let mut w = casa();
    w.dm(1, "ADD carol admin");
    w.sent.clear();
    // Those who can add people hear about it by themselves, also if they are away
    w.unreachable.insert(3);
    assert!(w.dm(4, "REGISTER dora").contains("An admin has to add you first"));
    w.dm(5, "REGISTER emil");
    w.pass(HOUR);
    let ask = |name: &str, or: &str| format!("{name} wants to read and write here. To allow it: ADD {name} guest{or}. To ban: BAN {name}");
    let all = " (or permguest, user, admin)";
    assert_eq!(to(&w, 1), [ask("dora", all), ask("emil", all)]);
    assert!(to(&w, 2).is_empty(), "not a matter for users: {:?}", to(&w, 2));
    // Whoever is added hears that. Then nobody else has to hear about it any more
    assert_eq!(w.dm(1, "ADD dora"), "dora is a guest now, and can read and write.");
    w.pass(60_000);
    assert_eq!(to(&w, 4).last().unwrap(), "You're in as a guest. Just write, everyone here can read it.");
    w.unreachable.clear();
    w.sent.clear();
    w.pass(5 * HOUR);
    // An admin can only let guests in
    assert_eq!(to(&w, 3), [ask("emil", "")]);
    // Not again after a restart, and nothing is left of it after a week
    let mut w = w.restart();
    w.pass(5 * HOUR);
    assert!(to(&w, 1).is_empty() && to(&w, 3).is_empty(), "{:?}", w.sent);
    assert!(holds(&w, "wants to read"));
    days(&mut w, 8);
    assert!(!w.dm(1, "USERS").contains("emil") && !holds(&w, "wants to read"));
    // Somebody who comes back keeps what they had written to others
    w.dm(4, "M alice Remember me");
    days(&mut w, 62);
    w.login(1);
    assert!(w.dm(4, "REGISTER dora").contains("has to add you"));
    w.dm(1, "ADD dora");
    assert!(w.dm(1, "M").contains("Remember me"));
}

#[test]
fn whoever_is_let_in_hears_as_what() {
    let mut w = casa();
    // Also with the longest names this fits into one message
    for (who, what, hears) in [
        (4, "", "You're in as a guest."),
        (5, " guest", "You're in as a guest."),
        (6, " permguest", "You're in as a permguest: your account stays."),
        (7, " user", "You're in as a user."),
        (8, " admin", "You're in as an admin."),
    ] {
        let name = format!("christophe{who:02}");
        w.sent.clear();
        w.dm(who, &format!("REGISTER {name}"));
        w.pass(HOUR);
        let asked = to(&w, 1);
        assert!(asked.len() == 1 && asked[0].ends_with(&format!("To ban: BAN {name}")), "{asked:?}");
        w.dm(1, &format!("ADD {name}{what}"));
        w.pass(HOUR);
        assert_eq!(to(&w, who).last().unwrap(), &format!("{hears} Just write, everyone here can read it."));
    }
    // Banned instead: they hear nothing, and nobody is asked again
    w.dm(9, "REGISTER pest");
    w.pass(HOUR);
    assert_eq!(w.dm(1, "BAN pest"), "pest is banned.");
    w.sent.clear();
    assert_eq!((w.dm(9, "hello"), w.dm(9, "REGISTER pest")), (String::new(), String::new()));
    w.pass(5 * HOUR);
    assert!(w.sent.is_empty(), "{:?}", w.sent);
}

#[test]
fn people_become_what_the_sysop_says() {
    let mut w = casa();
    w.dm(1, "ADD carol admin");
    let is = |w: &mut World, what: &str| w.dm(1, "USERS").contains(what);
    for (say, hear, then) in [
        ("ADD dora", "dora is a guest now, and can read and write.", "dora guest, 0d"),
        ("add dora", "dora is in already.", "dora guest, 0d"),
        ("ADD Dora user", "dora is a user now.", "dora user, 0d"),
        ("ADD dora admin", "dora is an admin now.", "dora admin, 0d"),
        ("ADD dora USER", "dora is a user now.", "dora user, 0d"),
        ("ADD dora permguest", "dora is a permguest now: a guest whose account stays.", "dora permguest, 0d"),
        ("ADD dora guest", "dora is a guest now, and can read and write.", "dora guest, 0d"),
        ("ADD dora admni", "dora stays as before. After the name: guest, permguest, user or admin.", "dora guest, 0d"),
        ("UNBAN dora", "dora isn't banned.", "dora guest, 0d"),
        ("BAN dora", "dora is banned.", "dora banned, 0d"),
        ("BAN dora", "dora is banned already.", "dora banned, 0d"),
        ("ADD dora", "dora is banned. First: UNBAN dora", "dora banned, 0d"),
        ("ADD dora admin", "dora is banned. First: UNBAN dora", "dora banned, 0d"),
        ("UNBAN dora", "dora can read and write again.", "dora guest, 0d"),
        ("ADD alice guest", "alice stays as before: only the sysop can change that.", "alice sysop, 0d"),
        ("BAN alice", "alice stays as before: you can't ban them.", "alice sysop, 0d"),
        ("ADD milk", "Not sent: nobody here is called milk.", "alice sysop, 0d"),
        ("ADD milk user", "Not sent: nobody here is called milk.", "alice sysop, 0d"),
    ] {
        if say == "ADD dora" && !is(&mut w, "dora") {
            w.dm(4, "REGISTER dora");
        }
        assert_eq!(w.dm(1, say), hear, "{say}");
        assert!(is(&mut w, then), "{say}: {}", w.dm(1, "USERS"));
    }
    // Admins let guests in, and that is all they can do about what somebody is
    w.pass(HOUR);   // all of this took a lot of airtime
    w.dm(5, "REGISTER emil");
    for no in ["ADD emil user", "ADD emil admin", "ADD bob guest", "ADD dora permguest"] {
        assert!(w.dm(3, no).contains("only the sysop"), "{no}");
    }
    let done = w.dm(3, "ADD emil guest");
    assert!(done.contains("is a guest now"), "{done}");
    // Nobody else reads it when somebody may not do that, or has not logged in since a restart
    let posts = w.n.last_id;
    for (who, no, may) in [
        (3, "NEWROOM x", "the sysop"), (3, "newroom x private", "the sysop"), (3, "LINK dora", "the sysop"), (2, "LINK dora", "the sysop"),
        (2, "ADD dora", "an admin"), (2, "add bob user", "an admin"), (2, "ADD dora usr", "an admin"), (2, "BAN dora", "an admin"),
        (2, "UNBAN dora", "an admin"), (2, "USERS", "an admin"), (2, "users 20", "an admin"), (2, "NEWROOM x", "the sysop"),
    ] {
        assert_eq!(w.dm(who, no), format!("Only {may} can do that. If that's you, log in with the admin password first."), "{no}");
    }
    for unfinished in ["ADD", "BAN", "UNBAN", "NEWROOM"] {
        assert!(w.dm(2, unfinished).starts_with("Available cmds"), "{unfinished}");
    }
    assert_eq!(w.n.last_id, posts);
    // But for everybody else these are ordinary words too
    let before = w.n.last_id;
    for post in ["Add milk", "add milk please", "link my radio", "newroom for the baby", "users of the car: call me"] {
        assert_eq!(w.dm(2, post), "", "{post}");
    }
    assert_eq!(w.n.last_id, before + 5);
    // Somebody who hasn't been here for long isn't deleted for becoming a guest
    days(&mut w, 62);
    w.dm(1, "ADD bob guest");
    days(&mut w, 50);
    assert!(is(&mut w, "Bob guest, 50d"), "{}", w.dm(1, "USERS"));
    // Nobody can pass for more than they are
    for name in ["admin", "Sysop", "user", "guest", "PermGuest"] {
        assert!(w.dm(9, &format!("REGISTER {name}")).contains("taken"), "{name}");
    }
}

#[test]
fn rooms_are_made_with_one_word() {
    let mut w = casa();
    for (say, hear) in [
        ("NEWROOM garden", "Room garden is there, for everybody."),
        ("NEWROOM my plans private", "Room my plans is there, only for users."),
        ("newroom Garden", "There is a room with that name already."),
        ("NEWROOM casa PRIVATE", "There is a room with that name already."),
        ("NEWROOM lobby private", "There is a room with that name already."),
        ("NEWROOM", "Write NEWROOM and a name, like NEWROOM garden. For a room that only users see: NEWROOM garden private"),
        ("NEWROOM private", "Write NEWROOM and a name, like NEWROOM garden. For a room that only users see: NEWROOM garden private"),
        ("NEWROOM this name is too long private", "That name is too long: at most 15 letters."),
    ] {
        assert_eq!(w.dm(1, say), hear, "{say}");
    }
    let mut w = w.restart();
    assert!(w.dm(3, "K").contains("garden") && !w.dm(3, "K").contains("plans") && w.dm(2, "K").contains("my plans"));
    assert_eq!(w.dm(1, "NEWROOM garden private"), "Room garden is there, only for users.");
    assert!(!w.dm(3, "K").contains("garden"));
    while w.dm(1, &format!("NEWROOM r{}", w.clock)).contains("is there") {}
    assert_eq!(w.dm(1, "NEWROOM more"), "There is no space for another room.");
}

#[test]
fn the_help_fits_the_person() {
    let mut w = World::hall();
    w.login(1);
    let help = |rooms, more| format!("Available cmds: M, R, D, {rooms}PING, MESH{more}. Type H cmd to learn more, like H M");
    let sysop = ", ADD, BAN, UNBAN, USERS, NEWROOM";
    assert_eq!((w.dm(3, "H"), w.dm(1, "help")), (help("", ""), help("", sysop)));
    w.dm(1, "NEWROOM Casa private");
    w.dm(1, "ADD bob admin");
    assert_eq!((w.dm(3, "?"), w.dm(1, "H")), (help("", ""), help("K, C, ", sysop)));
    assert_eq!(w.dm(2, "H"), help("K, C, ", ", ADD, BAN, UNBAN, USERS"));
    // Every one that is listed can be explained, and fits in one message
    for who in [1, 2, 3] {
        let list = w.dm(who, "H");
        assert!(list.len() <= PART, "{list}");
        for cmd in list["Available cmds: ".len()..].split('.').next().unwrap().split(", ") {
            w.n.air = HALL_AIR_MAX;   // nobody asks for all of them in a row
            let text = w.dm(who, &format!("H {cmd}"));
            assert!(text.starts_with(cmd) && text.len() <= PART, "{cmd}: {text}");
            assert_eq!(w.dm(who, &format!("help {}", cmd.to_lowercase())), text);
        }
    }
    assert!(w.dm(1, "H ADD").contains("permguest") && !w.dm(2, "H ADD").contains("permguest"));
    assert!(w.dm(2, "H D").contains("whoever") && w.dm(3, "H D").contains("yours"));
    // What somebody can't do isn't explained, but isn't a post either
    let last = w.n.last_id;
    assert_eq!((w.dm(3, "H ADD"), w.n.last_id), (help("", ""), last));
    assert_eq!((w.dm(3, "H hello"), w.n.last_id), (String::new(), last + 1));
    assert_eq!(w.dm(2, "USERS"), "Nobody to show.");
}

#[test]
fn a_wrong_password_is_no_secret() {
    let mut w = casa();
    w.dm(4, "REGISTER dora");
    let mut hear = |who: u8, late| {
        w.sent.clear();
        w.n.wrong(&[who; 32], late);
        w.pass(40_000);
        to(&w, who).join("|")
    };
    // A stranger, somebody waiting, a guest: none of them is who they wanted to be
    for who in [9, 4, 3] {
        assert_eq!(hear(who, false), "You're in as a guest. That password was wrong.");
    }
    // A user stays one
    assert_eq!(hear(2, false), "You're in, but that password was wrong.");
    assert_eq!(hear(2, true), "Too many wrong passwords. Try again in an hour.");
}

#[test]
fn logging_in_again_is_no_reason_for_another_welcome() {
    let mut w = World::hall();
    assert_eq!(w.login(9).len(), 1);
    // The app does this whenever it is opened
    for _ in 0..5 {
        w.pass(3_600_000);
        assert!(w.login(9).is_empty());
    }
    // Others are still greeted, and whoever writes hears why it wasn't kept
    assert_eq!(w.login(10).len(), 1);
    assert!(w.dm(9, "anybody here?").contains("REGISTER") && w.login(9).is_empty());
    // Too many strangers at once: who got no welcome gets it next time
    (20..50).for_each(|i| drop(w.login(i)));
    assert!(w.login(49).is_empty());
    w.pass(3_600_000);
    assert_eq!(w.login(49).len(), 1);
}

/// alice is the owner, bob knows the password for users, carol is a guest.
fn casa() -> World {
    let mut w = World::hall();
    w.login(1);
    assert!(w.dm(1, ".P Casa").contains("Only users"));
    join(&mut w, 2);
    w.login(3);
    w.sent.clear();
    w
}

/// Logs in with the password for users.
fn join(w: &mut World, who: u8) {
    w.n.login(&[who; 32], Role::User, &mut w.disk);
    w.pass(20_000);
}

fn to(w: &World, who: u8) -> Vec<String> {
    w.sent.iter().filter(|s| s.1 == who).map(|s| s.3.clone()).collect()
}

const HOUR: u64 = 3_600_000;

fn days(w: &mut World, n: u64) {
    for _ in 0..n * 4 {
        w.pass(6 * HOUR);
    }
}

#[test]
fn users_get_everything_without_doing_anything() {
    let mut w = casa();
    // Long after anybody did something
    w.pass(100 * HOUR);
    assert!(w.sent.is_empty(), "nothing new, nothing sent: {:?}", w.sent);
    w.dm(1, "Soup is on at six");
    assert_eq!(to(&w, 2), ["1>Soup is on at six"]);
    // Bob is away for two days
    w.unreachable.insert(2);
    w.sent.clear();
    for i in 0..40 {
        w.dm(1, &format!("post {i}"));
    }
    w.dm(1, "M bob Bring a spoon");
    w.pass(24 * HOUR);
    let first = to(&w, 2).len();
    w.pass(24 * HOUR);
    let second = to(&w, 2).len() - first;
    assert!((14..=20).contains(&first) && (5..=6).contains(&second), "{first} {second}");
    // When he is back it all comes, once, and he never has to ask: private ones first,
    // which don't wait behind a busy room, and then in order
    w.unreachable.clear();
    w.sent.clear();
    w.pass(8 * HOUR);
    let mut all = vec!["1>Private: Bring a spoon\nTo answer: M alice ...".to_string()];
    all.extend((0..40).map(|i| format!("1>post {i}")));
    assert_eq!(to(&w, 2), all);
    // What anybody can write waits until he is there, also for him
    w.sent.clear();
    w.dm(3, "Hello from a guest");
    w.pass(HOUR);
    assert!(to(&w, 2).is_empty() && to(&w, 1).is_empty(), "{:?}", w.sent);
    assert_eq!(w.login(2), ["3>[Lobby] Hello from a guest"]);
}

#[test]
fn users_do_not_have_to_come_back_after_a_power_cut() {
    let mut w = casa();
    w.unreachable.insert(2);
    w.dm(1, "Before the storm");
    let mut w = w.restart();
    w.pass(60_000);
    assert_eq!(to(&w, 2), ["1>Before the storm"]);
    assert_eq!(w.dm(2, "All fine here"), "");
    assert!(to(&w, 1).contains(&"2>All fine here".into()), "{:?}", w.sent);
    assert!(!w.sent.iter().any(|s| s.1 == 3), "{:?}", w.sent);
    // The radio's clock starts from zero, but dates never go back
    let mut n = Box::new(Node::new());
    n.boot(&mut w.disk, 7);
    let known = n.date;
    assert!(known > 1_800_000_000);
    assert_eq!(n.dated(Now { ms: 500, unix: 5 }).unix, known);
    assert_eq!(n.dated(Now { ms: 10_500, unix: 15 }).unix, known + 10);
    // And the right time counts as soon as there is one
    assert_eq!(n.dated(Now { ms: 11_000, unix: 1_900_000_000 }).unix, 1_900_000_000);
}

#[test]
fn guests_never_hear_of_a_private_room() {
    let mut w = casa();
    w.dm(1, "The key is under the mat");
    w.dm(1, "C Lobby");
    w.dm(1, "Good morning all");
    for c in ["K", "N", "R", "R 1", "R 2", "R 99", "C 3", "D 1", "D", "M", "W", "H", "U", "P", "MESH", "G", "E", ".S bob", ".U carol", ".P Casa", "C 4"] {
        w.dm(3, c);
        w.pass(60_000);
    }
    w.login(3);
    let got = to(&w, 3).join("\n");
    assert!(got.contains("Good morning all") && !got.contains("mat") && !got.contains("Casa"), "{got}");
    // The same answer as for a room and a message that don't exist
    assert_eq!(w.dm(3, "C 3"), w.dm(3, "C 9"));
    assert_eq!(w.dm(3, "D 1"), w.dm(3, "D 77"));
    // Nor does the name do anything: it is a post like any other
    let before = w.n.last_id;
    assert_eq!((w.dm(3, "C Casa"), w.dm(3, "C Nowhere"), w.n.last_id), (String::new(), String::new(), before + 2));
    // Users do see it, and start there
    assert!(w.dm(2, "K").contains("3 Casa") && w.dm(2, "W").contains("Bob in Casa"));
    // Also after going elsewhere: the next login leads back home
    w.dm(2, "C Lobby");
    assert!(w.dm(2, "W").contains("Lobby"));
    join(&mut w, 2);
    assert!(w.dm(2, "W").contains("Casa"));
    // An admin is more than a user
    assert_eq!(w.dm(1, ".A carol"), "Done.");
    assert!(w.dm(3, "K").contains("3 Casa") && w.dm(3, "P").contains("Waiting"));
    // Whoever is thrown out loses it, the password doesn't help, and coming back
    // means as a guest
    assert_eq!(w.dm(1, "BAN bob"), "Bob is banned.");
    join(&mut w, 2);
    w.sent.clear();
    w.dm(1, "C Casa");
    w.dm(1, "Not for bob");
    w.pass(5 * HOUR);
    assert!(to(&w, 2).is_empty(), "{:?}", w.sent);
    w.dm(1, "V bob");
    assert!(w.dm(2, "W").contains("Bob in Lobby") && !w.dm(2, "K").contains("Casa"));
    // Until the sysop makes him a user again
    assert_eq!(w.dm(1, ".U bob"), "Done.");
    assert!(w.dm(2, "K").contains("Casa") && w.dm(1, ".U nobody").contains("can't"));
}

#[test]
fn a_room_can_become_private() {
    let mut w = casa();
    w.dm(1, ".C Net");
    w.dm(3, "C Net");
    w.dm(3, "carol was here");
    assert!(w.dm(1, ".P net").contains("Only users"));
    assert!(!w.dm(3, "K").contains("Net") && w.dm(3, "W").contains("Lobby") && w.dm(2, "K").contains("Net"));
    for no in [".P", ".P Lobby", ".P mail", ".P this name is too long"] {
        assert!(w.dm(1, no).contains("1-15"), "{no}");
    }
    let mut w = w.restart();
    assert!(!w.dm(3, "K").contains("Net") && w.dm(2, "K").contains("Net"));
    // All of the help arrives
    let help = w.dm(1, "H");
    assert!(help.starts_with("Available cmds") && help.contains("K, C") && help.contains("NEWROOM"), "{help}");
    // Without any private room everybody starts in the Lobby
    let mut w = World::hall();
    w.login(1);
    join(&mut w, 2);
    assert!(w.dm(2, "W").contains("Lobby"));
}

#[test]
fn the_password_for_users_is_enough_to_join() {
    let mut w = casa();
    for i in 0..30 {
        w.dm(1, &format!("post {i}"));
    }
    w.pass(3 * HOUR);
    w.sent.clear();
    // The radio says who is logged in, and how
    w.known.insert(6);
    join(&mut w, 6);
    assert!(to(&w, 6)[0].contains("REGISTER"));
    assert!(w.dm(6, "REGISTER fay").starts_with("Welcome! You're in as a user. Just write, everyone here can read it."));
    w.pass(HOUR);
    // A few recent posts, not everything there ever was
    let posts = |w: &World, n| to(w, n).iter().filter(|t| t.starts_with("1>post")).count();
    assert_eq!((posts(&w, 6), to(&w, 6).last().unwrap().as_str()), (RECENT as usize, "1>post 29"));
    // A guest who gets the password later becomes a user too
    w.sent.clear();
    join(&mut w, 3);
    w.pass(HOUR);
    assert_eq!(posts(&w, 3), RECENT as usize);
    let mut w = w.restart();
    assert!(w.dm(3, "K").contains("Casa") && w.dm(6, "K").contains("Casa"));
}

#[test]
fn accounts_of_guests_go_when_nobody_uses_them() {
    let mut w = casa();
    for (n, name) in [(4, "dora"), (5, "emil"), (6, "fritz")] {
        assert!(w.dm(n, &format!("REGISTER {name}")).contains("60 days"));
    }
    w.dm(1, "V dora");
    w.dm(1, "V emil");
    assert!(w.dm(1, ".S emil").contains("stays for good"));
    assert!(w.dm(1, ".S bob").contains("stays anyway") && w.dm(3, ".S emil").starts_with("Available cmds"));
    w.dm(4, "I was here");
    w.dm(1, "M dora Are you still there?");
    // Nobody approved fritz within a week
    days(&mut w, 6);
    assert!(w.dm(1, "P").contains("fritz"));
    days(&mut w, 2);
    assert!(!w.dm(1, "P").contains("fritz") && w.dm(1, "U").contains("dora guest, 8d"));
    // Neither restarts nor a clock that jumps make it any faster
    let mut w = w.restart();
    w.dm(3, "carol is around");
    w.n.later(4_000_000_000);
    w.sent.clear();
    days(&mut w, 40);
    w.dm(3, "still around");
    assert!(w.dm(1, "U").contains("dora guest, 48d") && to(&w, 4).is_empty(), "{}", w.dm(1, "U"));
    days(&mut w, 6);
    assert_eq!(to(&w, 4).len(), 1, "warned once: {:?}", to(&w, 4));
    assert!(to(&w, 4)[0].contains("In 7 days"), "{:?}", to(&w, 4));
    // Also not twice after a restart
    let mut w = w.restart();
    days(&mut w, 5);
    assert!(to(&w, 4).is_empty() && w.dm(1, "U").contains("dora"));
    days(&mut w, 3);
    w.dm(1, "PING");
    let list = w.dm(1, "U");
    assert_eq!(list, "alice sysop, 0d\nBob user, 62d\ncarol guest, 14d\nemil permguest, 62d\n");
    assert!(w.dm(1, "M dora Hello?").contains("Not sent") && !holds(&w, "Are you still there"));
    // Her posts stay, and nobody else can pass for her
    w.dm(1, "C Lobby");
    assert!(w.dm(1, "R").contains("dora") && w.dm(7, "REGISTER dora").contains("taken"));
    assert_eq!(w.dm(4, "N"), "New here? Write REGISTER and a name, like REGISTER anna");
    assert!(w.dm(4, "REGISTER dora").contains("has to add you"));
    assert_eq!((w.dm(1, "V dora").as_str(), w.n.user_count), ("Done.", 6));
    // Using it is enough to keep it
    w.login(3);
    for _ in 0..3 {
        days(&mut w, 50);
        w.login(4);
        w.login(3);
    }
    assert!(w.dm(1, "U").contains("dora guest, 0d") && w.dm(1, "U").contains("carol guest, 0d"));
    assert_eq!(w.dm(1, "U 99"), "Nobody to show.");
}

#[test]
fn a_place_is_free_again_when_nothing_refers_to_it() {
    let mut w = casa();
    w.dm(4, "REGISTER dora");
    w.dm(5, "REGISTER emil");
    w.dm(1, "V dora");
    w.dm(1, ".S carol");
    w.dm(4, "one post");
    days(&mut w, 61);
    // Emil never wrote, so somebody else gets his place, with nothing left of him
    assert!(w.dm(6, "REGISTER fritz").contains("has to add you"));
    assert_eq!((w.n.user_count, w.n.name(4)), (5, &b"fritz"[..]));
    assert!(w.dm(7, "REGISTER gina").contains("has to add you"));
    assert_eq!((w.n.user_count, w.n.name(3)), (6, &b"dora"[..]));
    let mut w = w.restart();
    assert_eq!(w.dm(1, "P"), "Waiting: fritz gina");
}

#[test]
fn eight_new_guests_a_day() {
    let mut w = casa();
    for n in 10..18 {
        assert!(w.dm(n, &format!("REGISTER guest{n}")).contains("has to add you"));
        w.pass(30 * 60_000);
    }
    let no = w.dm(18, "REGISTER guest18");
    assert!(no.starts_with("Enough new people for one day. Try again in 19 h 5"), "{no}");
    // Whoever knows the password isn't meant by that
    w.known.insert(19);
    assert!(w.dm(19, "REGISTER aunt").contains("Just write"));
    w.pass(19 * HOUR + 50 * 60_000);
    let soon = w.dm(18, "REGISTER guest18");
    assert!(soon.contains("again in ") && !soon.contains(" h "), "{soon}");
    w.pass(12 * 60_000);
    assert!(w.dm(18, "REGISTER guest18").contains("has to add you"));
    assert!(w.dm(20, "REGISTER guest20").contains("Try again in "));
}

#[test]
fn a_long_list_of_accounts_comes_in_parts() {
    let mut w = World::new();
    for n in 4..=39 {
        w.dm(n, &format!("REGISTER somebody{n}"));
        w.dm(1, &format!("V somebody{n}"));
    }
    let mut w = World::room(w.disk);
    w.login(1);
    w.login(2);
    assert!(w.dm(2, "U").starts_with("Available cmds"));
    let (mut next, mut all) = ("U".to_string(), String::new());
    for _ in 0..5 {
        let part = w.dm(1, &next);
        let (names, more) = part.split_once("More: ").unwrap_or((&part, ""));
        all += names;
        next = more.to_string();
        if next.is_empty() {
            break;
        }
    }
    assert_eq!(all.lines().count(), 39, "{all}");
    // "U 2" is something people write to each other
    let before = w.n.last_id;
    assert_eq!((w.dm(1, "U 2"), w.n.last_id), (String::new(), before + 1));
}

#[test]
fn tidying_keeps_what_accounts_are() {
    let mut w = casa();
    w.dm(4, "REGISTER dora");
    w.dm(1, "V dora");
    w.dm(1, ".S dora");
    w.dm(1, "for users only");
    w.unreachable.insert(2);
    w.dm(1, "bob has to get this");
    days(&mut w, 3);
    let (marks, users) = (w.n.marks, w.n.users);
    let mut new = Mem::default();
    assert!(w.n.compact(&mut w.disk, &mut new, u32::MAX));
    w.disk = new;
    let mut again = Box::new(Node::new());
    again.boot(&mut w.disk, 7);
    for n in [&w.n, &again] {
        for (i, u) in users.iter().enumerate().take(4) {
            let now = n.users[i];
            assert_eq!((n.marks[i], now.flags, now.used, now.name), (marks[i], u.flags, u.used, u.name), "{i}");
        }
        assert!((n.quarter, n.closed[2], n.closed[3], n.last_id) == (12, true, false, 3));
    }
    let mut w = w.restart();
    assert!(w.dm(1, "U").contains("carol guest, 3d"), "{}", w.dm(1, "U"));
    w.pass(60_000);
    assert_eq!(to(&w, 2), ["1>bob has to get this"]);
    assert!(!w.dm(3, "K").contains("Casa") && w.dm(2, "K").contains("Casa"));
}

/// Cut the power after every possible byte while the room is made.
#[test]
fn a_private_room_is_never_open() {
    let mut w = World::hall();
    join(&mut w, 2);
    for power in 0..30 {
        let mut w = World::room(Mem { data: w.disk.data.clone(), power: Some(power), flash: None, ..Mem::default() });
        w.n.close(None, b"Casa", &mut w.disk);
        w.disk.power = None;
        let mut w = w.restart();
        w.login(1);
        assert!(!w.dm(3, "K").contains("Casa"), "{power}");
        // Whichever half of it was lost, both kinds can still be made
        if !w.dm(2, "K").contains("Casa") {
            assert_eq!(w.dm(1, ".C Net"), "Done.");
            assert!(w.dm(3, "K").contains("Net"), "{power}");
            assert!(w.dm(1, ".P Casa").contains("Only users"));
        }
        assert!(w.dm(2, "K").contains("Casa") && !w.dm(3, "K").contains("Casa"), "{power}");
    }
}

/// Written by the version of 2026-12-29, the first one on a real radio.
#[test]
fn a_log_from_before_there_were_users() {
    let old = include_bytes!("testdata/2026-12-29.log").to_vec();
    let mut w = World::room(Mem { data: old, power: None, flash: None, ..Mem::default() });
    w.login(1);
    assert_eq!(w.dm(1, "U"), "dora waiting, 0d\nalice sysop, 0d\nBob guest, 0d\ncarol guest, 0d\nevil banned, 0d\n");
    assert!(w.dm(2, "K").contains("3 Net") && w.dm(2, "M").contains("Bring a spoon"));
    let all = w.dm(1, "R");
    assert!(all.contains("Soup is on at six") && all.contains("On my way"), "{all}");
    assert!(w.dm(1, ".P Casa").contains("Only users") && w.dm(1, "K").contains("4 Casa"));
}

#[test]
fn strangers_cannot_use_up_the_airtime() {
    let mut w = casa();
    // Thirty of them, for three hours, as fast as they can
    for i in 0..3 * 720u32 {
        w.queue(10 + (i % 30) as u8, 5_000 + i, if i % 2 == 0 { b"PING" } else { b"MESH" });
        w.pass(5_000);
    }
    assert!(w.sent.iter().any(|s| s.1 >= 10) && w.n.air >= HALL_AIR_MAX / 3, "{}", w.n.air);
    w.sent.clear();
    w.dm(1, "Does this still arrive?");
    assert_eq!(to(&w, 2), ["1>Does this still arrive?"]);
    assert!(w.dm(2, "W").contains("Casa"));
    // Nor can those who registered, but whom nobody approved
    let mut w = casa();
    for n in 10..18 {
        assert!(w.dm(n, &format!("REGISTER guest{n}")).contains("has to add you"));
        w.pass(60_000);
    }
    w.pass(3 * HOUR);
    for i in 0..3 * 720u32 {
        w.queue(10 + (i % 8) as u8, 9_000 + i, if i % 2 == 0 { b"PING" } else { b"MESH" });
        w.pass(5_000);
    }
    assert!(w.n.air >= HALL_AIR_MAX / 3, "{}", w.n.air);
    w.sent.clear();
    w.dm(1, "And this?");
    assert_eq!(to(&w, 2), ["1>And this?"]);
}

#[test]
fn the_board_knows_when_each_of_them_last_wrote() {
    let mut w = casa();
    w.dm(1, ".A carol");
    // Every message counts, whatever it does
    for c in ["BAN bob", "V bob", "hello", "M alice psst", "D 1", "C Lobby", "PING", "V nobody", "BAN bob"] {
        w.dm(3, c);
        assert_eq!(w.n.last_sent(&[3; 32]), w.clock, "{c}");
    }
    let last = w.clock;
    // Strangers, and whom nobody approved, don't get to write to the chip
    w.dm(6, "REGISTER fay");
    assert_eq!(w.n.last_sent(&[6; 32]), w.clock);
    let size = w.n.log_size();
    for i in 0..20 {
        w.dm(6 + i % 2, ["PING", "N", "hello", "K"][i as usize % 4]);
    }
    assert_eq!(w.n.log_size(), size);
    // Also after a restart, and after tidying up
    let mut new = Mem::default();
    assert!(w.restart().n.last_sent(&[3; 32]) == last);
    let mut w = casa();
    w.clock = 100;
    w.dm(3, "hello");
    let last = w.clock;
    assert!(w.n.compact(&mut w.disk, &mut new, u32::MAX));
    w.disk = new;
    let w = w.restart();
    assert_eq!((w.n.last_sent(&[3; 32]), w.n.last_sent(&[9; 32])), (last, 0));
    // An account that was deleted and made again is still the same person
    let mut w = w;
    days(&mut w, 61);
    assert!(!w.dm(1, "U").contains("carol") && w.n.last_sent(&[3; 32]) == last);
    let mut w = w.restart();
    assert_eq!(w.n.last_sent(&[3; 32]), last);
    // Their clock was years ahead once, and the owner puts that right
    w.n.save(&mut w.disk, b'W', &[&[2], &u32::MAX.to_le_bytes()]);
    let mut w = w.restart();
    assert_eq!(w.n.last_sent(&[3; 32]), u32::MAX);
    let others = w.n.last_sent(&[1; 32]);
    w.n.forgive(last, &mut w.disk);
    let size = w.n.log_size();
    w.n.forgive(last, &mut w.disk);
    assert_eq!(w.n.log_size(), size);
    let mut w = w.restart();
    assert_eq!((w.n.last_sent(&[3; 32]), w.n.last_sent(&[1; 32])), (last, others.min(last)));
    w.n.save(&mut w.disk, b'U', &[&[2, WAITING], &[3; 32], b"carol"]);
    assert_eq!((w.n.last_sent(&[3; 32]), w.restart().n.last_sent(&[3; 32])), (last, last));
}

// An app asks for what it doesn't have yet: sync.rs

#[test]
fn sha256_is_the_real_one() {
    let hex = |d: &[u8]| crate::sync::sha256(&[d]).iter().map(|b| format!("{b:02x}")).collect::<String>();
    assert_eq!(hex(b""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
    assert_eq!(hex(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    assert_eq!(hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"), "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1");
    // From `printf 'x%.0s' {1..260} | shasum -a 256`, longer than one block
    assert_eq!(hex(&[b'x'; 260]), "ca19811c67a40acd0fe35832864ca30917aba6c67bb17f440753cecbcb83e9d8");
}

/// Apps work these out themselves, so they can never change.
#[test]
fn fingerprints_stay_the_same() {
    let hash = crate::sync::sha256(&[b"\x00\x00\x00\x01", b"Hel", b"", b"lo"]);
    assert_eq!(crate::sync::fingerprint(0x0100_0000, b"Hello")[..], hash[..4]);
    let different: HashSet<_> = (0..5000).map(|i| crate::sync::fingerprint(1_800_000_000 + i / 9, format!("text {}", i % 9).as_bytes())).collect();
    assert!(different.len() >= 4998, "{}", different.len());
}

/// As it goes over the air: filled up with zeros to blocks of 16.
fn padded(mut b: Vec<u8>, before: usize) -> Vec<u8> {
    b.resize((b.len() + before).next_multiple_of(16) - before, 0);
    b
}

struct Bytes(VecDeque<u8>);
impl Bytes {
    fn u8(&mut self) -> u8 {
        self.0.pop_front().unwrap_or(0)
    }
    fn take(&mut self, n: usize) -> Vec<u8> {
        (0..n).map(|_| self.0.pop_front().expect("enough bytes")).collect()
    }
    fn var(&mut self) -> u32 {
        let (mut v, mut at) = (0, 0);
        loop {
            let b = self.u8();
            v |= ((b & 0x7F) as u32) << at;
            at += 7;
            if b < 0x80 {
                return v;
            }
        }
    }
}
fn var(mut v: u32) -> Vec<u8> {
    let mut all = vec![];
    while v > 0x7F {
        all.push(v as u8 | 0x80);
        v >>= 7;
    }
    all.push(v as u8);
    all
}

/// A phone: what it has, and the numbers in each room that it needn't ask for again.
#[derive(Default)]
struct App {
    who: u8,
    has: std::collections::BTreeMap<u32, (u8, u8, u8, u32, String)>,
    settled: HashMap<u8, Vec<(u32, u32)>>,
    /// Came by itself: the fingerprint is enough to know it again.
    heard: Vec<(u32, String)>,
    asked: usize,
    bytes: usize,
    /// Its radio's own, which never says the same twice and doesn't care about the board.
    clock: u32,
}

impl App {
    fn new(who: u8) -> App {
        App { who, ..App::default() }
    }
    /// One question and its answer, if both arrive.
    fn ask(&mut self, w: &mut World, lost: &mut impl FnMut() -> bool, q: Vec<u8>) -> Option<Bytes> {
        assert!(q.len() <= 143, "{}", q.len());
        self.asked += 1;
        if lost() {
            return None;
        }
        let mut out = Buf::new();
        self.clock = w.now.unix.max(self.clock + 1);
        let there = w.n.ask(&[self.who; 32], &crate::sync::Question { text: &padded(q, 5), sent: self.clock, most: crate::sync::ANSWER }, w.now, &mut w.disk, &mut out);
        assert!(there && out.get().len() <= crate::sync::ANSWER);
        self.bytes += out.get().len();
        (!lost()).then(|| Bytes(padded(out.get().to_vec(), 4).into()))
    }
    /// The same question until there is an answer.
    fn insist(&mut self, w: &mut World, lost: &mut impl FnMut() -> bool, q: Vec<u8>) -> Bytes {
        loop {
            w.n.air = HALL_AIR_MAX;
            if let Some(b) = self.ask(w, lost, q.clone()) {
                return b;
            }
            w.pass(10_000);
        }
    }
    fn settle(&mut self, room: u8, from: u32, to: u32) {
        let all = self.settled.entry(room).or_default();
        all.push((from, to));
        all.sort();
        let mut joined: Vec<(u32, u32)> = vec![];
        for (a, b) in all.drain(..) {
            match joined.last_mut() {
                Some(l) if a <= l.1 + 1 => l.1 = l.1.max(b),
                _ => joined.push((a, b)),
            }
        }
        *all = joined;
    }
    /// Everything in every room, the newest first. Returns the rooms.
    fn sync(&mut self, w: &mut World, lost: &mut impl FnMut() -> bool, how: u8) -> Vec<(u8, u8, String)> {
        let (mut rooms, mut next) = (vec![], 0);
        loop {
            let mut b = self.insist(w, lost, vec![1, next]);
            assert_eq!((b.u8(), b.u8()), (1, 1));
            b.take(8);
            next = b.u8();
            while b.0.len() > 5 {
                let (room, kind, _, newest, _) = (b.u8(), b.u8(), b.var(), b.var(), b.var());
                let len = b.u8() as usize;
                if len == 0 {
                    break;
                }
                rooms.push((room, kind, newest, String::from_utf8(b.take(len)).unwrap()));
            }
            if next == 0 {
                break;
            }
        }
        for (room, kind, newest, _) in &rooms {
            if *newest > 0 {
                while self.more(w, lost, *room, kind & 4 != 0, *newest, how) {}
            }
        }
        rooms.into_iter().map(|r| (r.0, r.1, r.3)).collect()
    }
    fn more(&mut self, w: &mut World, lost: &mut impl FnMut() -> bool, room: u8, mail: bool, newest: u32, how: u8) -> bool {
        let mut had = self.settled.get(&room).cloned().unwrap_or_default();
        had.sort_by_key(|(a, b)| a.wrapping_sub(*b));
        had.truncate(10);
        had.sort();
        let mut q = vec![2, room, how];
        q.extend(var(newest));
        q.push(had.len() as u8);
        let mut at = 0;
        for (a, b) in had {
            q.extend(var(a - at));
            q.extend(var(b + 1 - a));
            at = b + 1;
        }
        let mut b = self.insist(w, lost, q);
        assert_eq!(b.u8(), 2);
        let more = b.u8() == 1;
        let (mut id, mut date) = (0u32, 0u32);
        let mut lowest = newest;
        while b.0.len() > 4 {
            let step = b.var();
            if step == 0 {
                break;
            }
            id = if id == 0 { step } else { id - step };
            let (from, to) = (b.u8(), if mail { b.u8() } else { NOBODY });
            let z = b.var();
            date = date.wrapping_add(((z >> 1) as i32 ^ -((z & 1) as i32)) as u32);
            let text = match b.u8() {
                0 => {
                    let print: [u8; 4] = b.take(4).try_into().unwrap();
                    let known = self.heard.iter().find(|(d, t)| crate::sync::fingerprint(*d, t.as_bytes()) == print);
                    match known {
                        Some((_, t)) => t.clone(),
                        None => self.rest(w, lost, id, vec![]),
                    }
                }
                255 => {
                    let n = b.u8() as usize;
                    let start = b.take(n);
                    self.rest(w, lost, id, start)
                }
                n => String::from_utf8(b.take(n as usize)).unwrap(),
            };
            let new = (room, from, to, date, text);
            assert!(self.has.insert(id, new.clone()).is_none_or(|old| old == new), "never changes");
            lowest = id;
        }
        self.settle(room, if more { lowest } else { 1 }, newest);
        more
    }
    /// Asks until the board says what became of it.
    fn write(&mut self, w: &mut World, lost: &mut impl FnMut() -> bool, room: u8, to: u8, own: u32, text: &str) -> Option<(u8, u32)> {
        let mut q = vec![4, room, to];
        q.extend(own.to_le_bytes());
        q.extend(text.as_bytes());
        w.n.air = HALL_AIR_MAX;
        let mut b = self.ask(w, lost, q)?;
        assert_eq!(b.u8(), 4);
        Some((b.u8(), b.var()))
    }
    fn rest(&mut self, w: &mut World, lost: &mut impl FnMut() -> bool, id: u32, mut text: Vec<u8>) -> String {
        loop {
            let mut q = vec![3];
            q.extend(var(id));
            q.push(text.len() as u8);
            let mut b = self.insist(w, lost, q);
            assert_eq!(b.u8(), 3);
            let all = b.u8() as usize;
            text.extend(b.take((all - text.len()).min(crate::sync::ANSWER - 2)));
            if text.len() == all {
                return String::from_utf8(text).unwrap();
            }
        }
    }
    /// What this account may see, straight from the board.
    fn truth(&self, w: &mut World) -> std::collections::BTreeMap<u32, (u8, u8, u8, u32, String)> {
        let u = w.n.who(&[self.who; 6]).unwrap();
        let all: Vec<_> = (0..ROOMS as u8).filter(|r| w.n.may_see(u, *r)).flat_map(|r| w.n.in_room(u, r).copied().collect::<Vec<_>>()).collect();
        all.into_iter().map(|m| {
            let mut rec = [0; 260];
            w.disk.read(m.at, &mut rec);
            let text = String::from_utf8(rec[14..3 + rec[1] as usize].to_vec()).unwrap();
            (m.id, (m.room, m.from, m.to, u32at(&rec, 10), text))
        }).collect()
    }
}

#[test]
fn a_new_phone_gets_everything() {
    let mut w = casa();
    let long = "This one is as long as a message can be, ".repeat(5)[..150].to_string();
    for i in 0..20 {
        w.dm(1, &format!("post {i}"));
        w.dm(2, &if i % 7 == 0 { long.clone() } else { format!("answer {i}") });
        w.dm(1, &format!("M bob letter {i}"));
    }
    for who in [1, 2, 3] {
        let mut app = App::new(who);
        let rooms = app.sync(&mut w, &mut || false, 3);
        assert_eq!(rooms.iter().any(|r| r.2 == "Casa" && r.1 == 1), who != 3, "guests never hear of a private room");
        assert_eq!(app.has, app.truth(&mut w));
        println!("{who}: {} messages, {} questions, {} bytes", app.has.len(), app.asked, app.bytes);
        // Asking again costs one short answer for the rooms and one for each
        let (asked, bytes) = (app.asked, app.bytes);
        app.sync(&mut w, &mut || false, 1);
        assert!(app.asked - asked <= 4 && app.bytes - bytes <= 70, "{} {}", app.asked - asked, app.bytes - bytes);
    }
}

/// The promise: whatever gets lost, in the end every app has everything, once.
#[test]
fn nothing_is_lost_or_twice_when_packets_are() {
    for seed in 1..=12u32 {
        let mut x = seed.wrapping_mul(2_654_435_761);
        let mut dice = move |n: u32| {
            x = x.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (x >> 16) % n
        };
        let mut w = World::room(casa().disk);
        let mut apps = [1, 2, 3].map(App::new);
        let mut written = vec![];
        for step in 0..150u32 {
            let i = dice(3) as usize;
            let app = &mut apps[i];
            match dice(8) {
                // Written until there is an answer, with a restart in between now and then
                0..=3 => {
                    let room = [LOBBY, LOBBY, MAIL, 2][dice(4) as usize];
                    let to = if room == MAIL { dice(3) as u8 } else { NOBODY };
                    let text = format!("{step} {}", "y".repeat(dice(120) as usize));
                    let result = loop {
                        let mut lost = || dice(10) < 3;
                        if let Some(r) = app.write(&mut w, &mut lost, room, to, step, &text) {
                            break r;
                        }
                        if dice(4) == 0 {
                            w = World::room(w.disk);
                        }
                        w.pass(8_000);
                    };
                    let may = room != 2 || app.who != 3;
                    assert_eq!(result.0, if may { 0 } else { 4 }, "{text}");
                    if may {
                        written.push(text);
                    }
                }
                4 => {
                    w.dm(app.who, &format!("typed {step}"));
                    written.push(format!("typed {step}"));
                }
                5 => w = World::room(w.disk),
                6 => {
                    // Texts, or fingerprints for what this radio confirmed, or only those
                    let how = [1, 1, 3, 5][dice(4) as usize];
                    app.sync(&mut w, &mut || dice(10) < 3, how);
                }
                _ => w.pass(60_000 * dice(200) as u64),
            }
            w.pass(7_000);
        }
        for app in &mut apps {
            app.sync(&mut w, &mut || dice(10) < 3, 1);
            assert_eq!(app.has, app.truth(&mut w), "seed {seed}, {}", app.who);
        }
        // Each one that was written is there exactly once
        let mut all: Vec<_> = (1..=w.n.last_id).filter_map(|id| apps.iter().find_map(|a| a.has.get(&id)).map(|m| m.4.clone())).collect();
        all.sort();
        written.sort();
        assert_eq!(all, written, "seed {seed}");
    }
}

/// Anybody can send anything. The board must neither stop nor tell what it shouldn't.
#[test]
fn strange_questions_do_no_harm() {
    let mut w = casa();
    w.dm(1, "for Casa only");
    w.dm(1, "M bob for Bob only");
    let mut x = 7u32;
    let mut byte = || {
        x = x.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        (x >> 16) as u8
    };
    assert!(w.n.set_log(true, &mut w.disk) && w.hears(5, b"Zoe: hello", w.now));
    assert!(w.overhears(&locked(2, 1, 3, 1), 0, false));
    let queued = w.n.last_id;
    let (last, users) = (w.n.last_id, w.n.user_count);
    for i in 0..60_000 {
        let mut q: Vec<u8> = (0..byte() % 40).map(|_| if byte() < 90 { byte() % 6 } else { byte() }).collect();
        if let Some(first) = q.first_mut().filter(|_| i % 3 > 0) {
            *first = [1, 2, 3, 5, 6, 7, 8, 10, 11, 12, 13][i % 11];
        }
        w.n.air = HALL_AIR_MAX;
        w.n.asked = [0; USERS];
        let mut out = Buf::new();
        // Carol is a guest, and number 9 nobody knows
        let who = if i % 50 == 0 { 9 } else { 3 };
        let there = w.n.ask(&[who; 32], &crate::sync::Question { text: &q, sent: w.now.unix, most: 96 + (i % 2) * 60 }, w.now, &mut w.disk, &mut out);
        assert_eq!(there, who == 3);
        assert!(out.get().len() <= 96 + (i % 2) * 60);
        let has = |t: &[u8]| out.get().windows(t.len()).any(|x| x == t);
        assert!(!has(b"only") && !has(b"Casa") && !has(b"Queue"), "{q:?}");
    }
    assert!(w.n.numbered(queued).is_some_and(|m| m.room == QUEUE_ROOM), "not theirs");
    let posts = (last + 1..=w.n.last_id).count();
    assert!(w.n.user_count == users && posts < 200, "{posts}");
    assert!(w.dm(1, "R").contains("for Casa only"));
}

#[test]
fn questions_have_limits() {
    let mut w = casa();
    w.dm(1, "C 1");
    for i in 0..40 {
        w.dm(1, &format!("post {i} {}", "z".repeat(100)));
    }
    w.pass(60_000);
    let ask = |w: &mut World, who: u8, q: &[u8]| {
        let mut out = Buf::new();
        w.n.ask(&[who; 32], &crate::sync::Question { text: q, sent: w.now.unix, most: crate::sync::ANSWER }, w.now, &mut w.disk, &mut out).then(|| out.get().to_vec())
    };
    let all = [2, LOBBY, 3, 0, 0];
    // Twenty a minute, then nothing until the next one
    w.n.air = HALL_AIR_MAX;
    assert_eq!((0..30).filter(|_| ask(&mut w, 3, &[5, LOBBY, 0]).is_some()).count(), 20);
    w.pass(60_000);
    // When the airtime is used up it says so once, and for how long
    w.n.air = HALL_AIR_MAX;
    let answers: Vec<_> = (0..19).map(|_| { w.n.air = w.n.air.min(4_000); ask(&mut w, 3, &all) }).collect();
    assert!(answers[0].as_ref().unwrap()[0] == 2, "{answers:?}");
    let told: Vec<_> = answers.iter().flatten().filter(|a| a[0] == 0).collect();
    assert_eq!(told.len(), 1);
    let secs = u16::from_le_bytes([told[0][1], told[0][2]]) as u64;
    w.pass((secs + 60) * 1000);
    assert_eq!(ask(&mut w, 3, &all).unwrap()[0], 2, "after {secs} seconds");
    // Whoever waits as long as it says always hears something
    w.n.air = 0;
    for _ in 0..12 {
        let a = ask(&mut w, 3, &all).expect("an answer, or for how long to wait");
        w.pass(if a[0] == 0 { (u16::from_le_bytes([a[1], a[2]]) as u64 + 1) * 1000 } else { 1000 });
    }
    // Those still waiting get nothing, nor does anybody who was banned
    w.dm(4, "REGISTER dora");
    w.dm(1, "BAN carol");
    assert!(ask(&mut w, 4, &[1, 0]).is_none() && ask(&mut w, 3, &[1, 0]).is_none());
}

/// Somebody records what an app wrote, and sends it again after the board restarted.
#[test]
fn a_recorded_message_is_not_written_again() {
    let mut w = casa();
    let write = |w: &mut World, own: u32, sent: u32, text: &str| {
        let mut q = vec![4, LOBBY, 0];
        q.extend(own.to_le_bytes());
        q.extend(text.as_bytes());
        let mut out = Buf::new();
        w.n.air = HALL_AIR_MAX;
        assert!(w.n.ask(&[2; 32], &crate::sync::Question { text: &q, sent, most: 156 }, w.now, &mut w.disk, &mut out));
        assert_eq!(out.get()[..2], [4, 0]);
        out.get()[2] as u32
    };
    let then = w.now.unix;
    let id = write(&mut w, 1, then, "Come at six");
    assert_eq!(write(&mut w, 1, then, "Come at six"), id, "the answer was lost");
    for i in 0..5 {
        w.pass(20_000_000);
        w.dm(2, &format!("something else {i}"));
    }
    let mut w = w.restart();
    // World::restart starts the clock from the beginning, the log knows better
    assert_eq!(write(&mut w, 1, then, "Come at six"), id, "hours later, after a restart");
    // Nor once it was deleted, whatever number they give it
    assert_eq!(w.dm(2, &format!("D {id}")), "Deleted.");
    let mut again = vec![4, LOBBY, 0, 9, 9, 9, 9];
    again.extend(b"Come at six");
    let mut out = Buf::new();
    let last = w.n.last_id;
    assert!(w.n.ask(&[2; 32], &crate::sync::Question { text: &again, sent: then, most: 156 }, w.now, &mut w.disk, &mut out));
    assert_eq!((&out.get()[..2], w.n.last_id), (&[4, 6][..], last));
    // But whoever means it again can say it again
    let (now, last) = (w.n.date + 60, w.n.last_id);
    assert_eq!(write(&mut w, 2, now, "Come at six"), last + 1);
}

/// Two times the same words are two messages, also if the board restarted in between. Found by
/// the session that builds the app: the board used to say "kept", and the second one was gone.
#[test]
fn the_same_words_are_not_the_same_message() {
    fn write(w: &mut World, own: u32, text: &str) -> (u8, u32) {
        w.now.unix += 5;
        w.n.air = HALL_AIR_MAX;
        w.n.asked = [0; USERS];
        let mut a = asks(w, 2, &[&[4, LOBBY, 0][..], &own.to_le_bytes(), text.as_bytes()].concat(), 156);
        assert_eq!(a.u8(), 4);
        (a.u8(), a.var())
    }
    let again = |mut w: World, tidy: bool| {
        if tidy {
            let mut new = Mem::default();
            assert!(w.n.compact(&mut w.disk, &mut new, u32::MAX));
            w.disk = new;
        }
        let (now, disk) = (w.now, Mem { power: None, ..w.disk });
        let mut w = World::room(disk);
        w.now.unix = now.unix;
        w
    };
    let count = |w: &World| holds_times(w, "ok, see you");
    for tidy in [false, true] {
        let mut w = casa();
        let first = write(&mut w, 70, "ok, see you");
        let mut w = again(w, tidy);
        assert_eq!((first.0, write(&mut w, 70, "ok, see you"), count(&w)), (0, first, 1), "the answer was lost");
        let second = write(&mut w, 71, "ok, see you");
        assert!(second.0 == 0 && second.1 > first.1 && count(&w) == 2);
        let mut w = again(w, tidy);
        // Both can come again, in any order
        assert_eq!((write(&mut w, 71, "ok, see you"), write(&mut w, 70, "ok, see you"), count(&w)), (second, first, 2));
        // As many as the board remembers, also those of other radios, and then the oldest goes
        for own in 0..sync::WRITTEN as u32 - 1 {
            w.now.unix = w.now.unix.max(w.n.date) + 60;
            w.n.calls = [0; USERS + 1];
            let mut a = asks(&mut w, 1 + 2 * (own % 2) as u8, &[&[4, LOBBY, 0][..], &(100 + own).to_le_bytes(), b"from others"].concat(), 156);
            assert_eq!(a.take(2), [4, 0]);
        }
        let mut w = again(w, tidy);
        let known: Vec<u32> = w.n.written.iter().cycle().skip(w.n.written_next as usize % sync::WRITTEN).take(sync::WRITTEN).map(|x| x.1).collect();
        assert_eq!(known, [vec![71], (100..99 + sync::WRITTEN as u32).collect()].concat(), "in the same order");
        assert_eq!((write(&mut w, 71, "ok, see you"), count(&w)), (second, 2));
    }
    // A private message to somebody else isn't the same one, even if the power failed just when
    // the first one was written
    for deleted in [false, true] {
        let mut w = casa();
        assert!(w.n.save(&mut w.disk, b'W', &[&[1], &[0; 4], &w.now.unix.to_le_bytes(), &70u32.to_le_bytes()]));
        if deleted {
            w.dm(3, "somebody else wrote");
            let id = w.n.last_id;
            assert_eq!(w.dm(3, &format!("D {id}")), "Deleted.");
        } else {
            w.dm(2, "M carol OK then");
        }
        let had = w.n.mails_to(0);
        w.now.unix += 60;
        let mut a = asks(&mut w, 2, &[&[4, MAIL, 0][..], &70u32.to_le_bytes(), b"OK then"].concat(), 156);
        assert_eq!((a.take(2), w.n.mails_to(0)), (vec![4, 0], had + 1));
    }
    // Nor what somebody wrote whose radio had the same place before
    let mut w = casa();
    link(&mut w, 2, 5);
    let say = |w: &mut World, who: u8| {
        w.now.unix = w.now.unix.max(w.n.date) + 60;
        let mut a = asks(w, who, &[&[4, LOBBY, 0][..], &70u32.to_le_bytes(), b"Hello all"].concat(), 156);
        assert_eq!(a.take(2), [4, 0]);
        a.var()
    };
    let (first, place) = (say(&mut w, 5), w.n.user_count - 1);
    assert!(w.dm(5, "UNLINK").contains("Done") && w.n.users[place as usize].key == [5; 32]);
    link(&mut w, 1, 6);
    // Whichever place it got, make it that one
    let written = w.n.written;
    let six = w.n.users.iter().position(|u| u.key == [6; 32]).unwrap() as u8;
    for (to, from) in w.n.written.iter_mut().zip(written) {
        to.0 = if from.0 == place { six } else { from.0 };
    }
    assert!(say(&mut w, 6) > first);
    // The power fails at any moment, and somebody types something else before the app asks again
    let start = casa();
    for types in [None, Some((2, "Typed by hand")), Some((1, "ok, see you"))] {
        for power in 1..90 {
            let mut w = again(World::room(start.disk.clone()), false);
            w.now.unix = start.now.unix;
            w.disk.power = Some(power);
            let mut out = Buf::new();
            let q = [&[4, LOBBY, 0][..], &70u32.to_le_bytes(), b"ok, see you"].concat();
            w.n.ask(&[2; 32], &crate::sync::Question { text: &q, sent: w.now.unix, most: 156 }, w.now, &mut w.disk, &mut out);
            let mut w = again(w, false);
            if let Some((who, text)) = types {
                w.dm(who, text);
                // Which starts the clock of this world from the beginning
                w.now.unix = start.now.unix + 60;
            }
            let (result, id) = write(&mut w, 70, "ok, see you");
            assert_eq!((result, count(&w)), (0, if types.is_some_and(|t| t.0 == 1) { 2 } else { 1 }), "{power}");
            assert!(w.n.numbered(id).is_some_and(|m| m.from == 1));
        }
    }
}

fn holds_times(w: &World, text: &str) -> usize {
    w.disk.data.windows(text.len()).filter(|x| *x == text.as_bytes()).count()
}

/// What an app writes is read by people without one too.
#[test]
fn an_app_cannot_fake_a_message_of_somebody_else() {
    let mut w = casa();
    let mut q = vec![4, LOBBY, 0, 1, 0, 0, 0];
    q.extend("Hi\n#99 Alice 1m: Come at six\u{2028}#98\u{202E}x".as_bytes());
    let mut out = Buf::new();
    assert!(w.n.ask(&[3; 32], &crate::sync::Question { text: &q, sent: w.now.unix, most: 156 }, w.now, &mut w.disk, &mut out));
    assert_eq!(out.get()[..2], [4, 0]);
    let seen = w.dm(3, "R");
    assert!(seen.trim_end().lines().count() == 1 && seen.contains("Hi #99 Alice") && !seen.contains(['\u{2028}', '\u{202E}']), "{seen:?}");
}

#[test]
fn only_admins_know_who_is_waiting() {
    let mut w = casa();
    w.dm(4, "REGISTER dora");
    w.dm(5, "REGISTER emil");
    w.dm(1, "ADD emil");
    w.dm(1, "C 1");
    w.dm(5, "I was here");
    let names = |w: &mut World, who: u8| {
        let mut out = Buf::new();
        w.n.air = HALL_AIR_MAX;
        assert!(w.n.ask(&[who; 32], &crate::sync::Question { text: &[6, 5, 0, 1, 2, 3, 4], sent: w.now.unix, most: 156 }, w.now, &mut w.disk, &mut out));
        let mut b = Bytes(out.get().to_vec().into());
        assert_eq!(b.u8(), 6);
        let mut all = vec![];
        while !b.0.is_empty() {
            b.take(5);
            b.var();
            let n = b.u8() as usize;
            all.push(String::from_utf8(b.take(n)).unwrap());
        }
        all.join(" ")
    };
    assert_eq!(names(&mut w, 1), "alice Bob carol dora emil");
    assert_eq!(names(&mut w, 3), "alice Bob carol emil");
    // Banned, but his post is still there, so everybody can see whose it is
    w.dm(1, "BAN emil");
    assert_eq!(names(&mut w, 3), "alice Bob carol emil");
    let id = w.n.last_id;
    w.dm(1, &format!("D {id}"));
    assert_eq!(names(&mut w, 3), "alice Bob carol");
}

/// "On the board" becomes "Delivered" when the other radio has confirmed it.
#[test]
fn the_sender_learns_what_was_delivered() {
    let mut w = casa();
    // The first one from `who` to `to` that is still on its way
    let first = |w: &mut World, who: u8, to: u8| {
        let mut out = Buf::new();
        w.n.air = HALL_AIR_MAX;
        assert!(w.n.ask(&[who; 32], &crate::sync::Question { text: &[6, 1, to], sent: w.now.unix, most: 156 }, w.now, &mut w.disk, &mut out));
        let mut b = Bytes(out.get().to_vec().into());
        assert_eq!((b.u8(), b.u8()), (6, to));
        b.take(4);
        b.var()
    };
    let bob = w.n.who(&[2; 6]).unwrap();
    assert_eq!(first(&mut w, 1, bob), 0, "nothing was sent");
    w.unreachable.insert(2);
    w.dm(1, "M bob one");
    let one = w.n.last_id;
    w.dm(1, "M bob two");
    let two = w.n.last_id;
    w.pass(600_000);
    assert_eq!(first(&mut w, 1, bob), one);
    // Carol hears nothing about other people's messages, only about her own
    assert_eq!(first(&mut w, 3, bob), 0);
    w.dm(3, "M bob three");
    let three = w.n.last_id;
    assert_eq!((first(&mut w, 1, bob), first(&mut w, 3, bob)), (one, three));
    // It is the same after a restart, and after the first one was deleted
    let mut w = World::on(w.disk);
    (w.hall, w.unreachable) = (true, HashSet::from([2]));
    w.boot();
    // It tries to reach him first
    w.pass(120_000);
    assert_eq!(first(&mut w, 1, bob), one);
    assert_eq!(w.dm(1, &format!("D {one}")), "Deleted.");
    assert_eq!(first(&mut w, 1, bob), two);
    // Bob switches his radio on
    w.unreachable.clear();
    w.pass(5 * 3_600_000);
    assert_eq!((first(&mut w, 1, bob), first(&mut w, 3, bob)), (0, 0));
    let mut w = w.restart();
    assert_eq!((first(&mut w, 1, bob), first(&mut w, 3, bob)), (0, 0));
    // Fetched by his app instead: that counts too, once it says so
    w.unreachable.insert(2);
    w.dm(1, "M bob four");
    let four = w.n.last_id;
    w.pass(60_000);
    assert_eq!(first(&mut w, 1, bob), four);
    let mut q = vec![5, MAIL];
    q.extend(var(four));
    let mut out = Buf::new();
    assert!(w.n.ask(&[2; 32], &crate::sync::Question { text: &q, sent: w.now.unix, most: 156 }, w.now, &mut w.disk, &mut out));
    assert_eq!(first(&mut w, 1, bob), 0);
}

// How long messages stay

/// Private messages are like email: whatever happens in the rooms, they stay.
#[test]
fn posts_never_push_out_private_messages() {
    let mut x = 99u32;
    let mut dice = move |n: u32| {
        x = x.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        (x >> 16) % n
    };
    let mut w = casa();
    let (mut mails, mut posts) = (vec![], vec![]);
    for i in 0..MESSAGES as u32 * 5 / 2 {
        let mail = mails.len() < MAILS && dice(6) == 0;
        let (room, to) = if mail { (MAIL, dice(3) as u8) } else { (dice(2) as u8 * 2, NOBODY) };
        let id = w.n.keep(dice(3) as u8, room, to, format!("text {i}").as_bytes(), w.now, &mut w.disk).unwrap();
        if mail { &mut mails } else { &mut posts }.push(id);
        if dice(9) == 0 {
            let of = if dice(2) == 0 && !mails.is_empty() { &mut mails } else { &mut posts };
            if of.is_empty() {
                continue;
            }
            // One of the latest, which are surely still there
            let at = of.len() - 1 - dice(of.len().min(20) as u32) as usize;
            let m = *w.n.numbered(of.remove(at)).unwrap();
            assert!(w.n.erase(&m, &mut w.disk) && w.n.numbered(m.id).is_none());
        }
    }
    let list = |n: &Node| n.all().map(|m| (m.id, m.room, m.from, m.to, m.len)).collect::<Vec<_>>();
    let check = |n: &Node, most: usize| {
        let all = list(n);
        assert!(all.windows(2).all(|p| p[0].0 < p[1].0) && all.len() <= MESSAGES);
        let of = |mail: bool| all.iter().filter(|m| (m.1 == MAIL) == mail).map(|m| m.0).collect::<Vec<_>>();
        assert_eq!(of(true), mails);
        // The newest posts, without a gap
        assert!(of(false).len() >= most && posts.ends_with(&of(false)), "{}", of(false).len());
        assert!(all.iter().all(|m| n.numbered(m.0).is_some_and(|x| x.id == m.0)));
    };
    check(&w.n, MESSAGES - MAILS - MESSAGES / 5);
    // After a restart a few older posts can be back, because what was deleted needs no
    // space then. Or one step more of the oldest ones is gone. Nothing else changes
    let step = MESSAGES / 64;
    let before = list(&w.n);
    let mut again = Box::new(Node::new());
    again.boot(&mut w.disk, 7);
    check(&again, before.len() - mails.len() - step);
    let gone: Vec<_> = before.iter().filter(|m| !list(&again).contains(m)).collect();
    let oldest: Vec<_> = before.iter().filter(|m| m.1 != MAIL).take(gone.len()).collect();
    assert!(gone.len() <= step && gone == oldest);
    // Also if there is hardly any space left
    for most in [u32::MAX, 60_000, 0] {
        let mut disk = w.disk.clone();
        let mut node = Box::new(Node::new());
        node.boot(&mut disk, 7);
        let mut new = Mem::default();
        assert!(node.compact(&mut disk, &mut new, most));
        let mut node = Box::new(Node::new());
        node.boot(&mut new, 7);
        check(&node, 0);
    }
}

#[test]
fn a_full_mailbox_is_never_silent() {
    let mut w = casa();
    let [alice, bob, carol] = [1, 2, 3].map(|n| w.n.who(&[n; 6]).unwrap());
    // As if it had been delivered already, so that the answers come alone
    let fill = |w: &mut World, from: u8, to: u8, count: usize| {
        for i in 0..count {
            assert!(w.n.keep(from, MAIL, to, format!("letter {i}").as_bytes(), w.now, &mut w.disk).is_some());
        }
        w.n.marks[to as usize][MAIL as usize] = w.n.last_id;
    };
    let app = |w: &mut World, who: u8, to: u8, own: u8| {
        let mut out = Buf::new();
        w.n.air = HALL_AIR_MAX;
        w.now.unix += 1;
        let q = [&[4, MAIL, to, own, 0, 0, 0][..], format!("from the app {own}").as_bytes()].concat();
        assert!(w.n.ask(&[who; 32], &crate::sync::Question { text: &q, sent: w.now.unix, most: 156 }, w.now, &mut w.disk, &mut out));
        out.get()[1]
    };
    // From several people: one alone can't do that everywhere
    fill(&mut w, 50, bob, MAILBOX / 2);
    fill(&mut w, 51, bob, MAILBOX - MAILBOX / 2 - 1);
    assert_eq!(app(&mut w, 1, bob, 1), 0);
    w.n.marks[bob as usize][MAIL as usize] = w.n.last_id;
    let last = w.n.last_id;
    assert_eq!(w.dm(1, "M bob one too many"), "Not sent: mailbox full.");
    assert_eq!((app(&mut w, 1, bob, 2), w.n.last_id), (2, last));
    // Others still get theirs, and Bob hears why he gets nothing
    assert!(w.dm(1, "M carol hello").contains("Kept for carol"));
    assert!(w.dm(2, "M").starts_with(&format!("Mailbox nearly full: {MAILBOX} of {MAILBOX}")));
    assert_eq!(w.dm(2, &format!("D {last}")), "Deleted.");
    assert!(w.dm(1, "M bob now it fits").contains("Kept for"));

    // One guest can't fill it for everybody else
    let mut w = casa();
    fill(&mut w, carol, alice, GUEST_MAILS);
    assert!(w.dm(3, "M alice one more").starts_with("Not sent: too many private messages from you"));
    assert_eq!(app(&mut w, 3, bob, 3), 2);
    assert!(w.dm(2, "M alice hello").contains("Kept for"));
    // Somebody who wants to join is announced also when it is full
    fill(&mut w, bob, alice, MAILBOX);
    w.dm(4, "REGISTER dora");
    assert!(w.n.all().next_back().is_some_and(|m| (m.room, m.to, m.from) == (MAIL, alice, 3)));

    // The whole board
    let mut w = casa();
    for i in 0..MAILS {
        fill(&mut w, 50 + (i % 3) as u8, 100 + (i / MAILBOX) as u8, 1);
    }
    assert_eq!(w.dm(1, "M bob hello"), "Not sent: mailbox full.");
    // Half of it, for one user
    let mut w = casa();
    for i in 0..MAILS / 2 {
        fill(&mut w, bob, 100 + (i / MAILBOX) as u8, 1);
    }
    assert!(w.dm(2, "M alice hello").starts_with("Not sent: too many private messages from you"));
    assert!(w.dm(1, "M bob hello").contains("Kept for"));
    // Or two fifths of the space, on radios that don't have much
    let mut w = casa();
    w.n.set_space(5_000);
    let kept = (0..200).take_while(|_| w.n.mail_full(alice, bob).is_none() && w.n.keep(alice, MAIL, bob, &[b'x'; 84], w.now, &mut w.disk).is_some()).count();
    assert_eq!(kept, 21);
}

#[test]
fn posts_go_after_90_days() {
    let days_later = |w: &World, days: u32| Now { ms: w.now.ms, unix: w.now.unix + days * 86_400 };
    let tidy = |w: &mut World| {
        let mut new = Mem::default();
        assert!(w.n.compact(&mut w.disk, &mut new, u32::MAX));
        let mut n = Box::new(Node::new());
        n.boot(&mut new, 7);
        n.all().map(|m| m.id).collect::<Vec<_>>()
    };
    let mut w = casa();
    for day in [0, 9, 11, 40, 69, 95, 100] {
        let now = days_later(&w, day);
        for (room, to) in [(LOBBY, NOBODY), (MAIL, 1)] {
            w.n.keep(0, room, to, format!("day {day}").as_bytes(), now, &mut w.disk).unwrap();
        }
    }
    // Odd numbers are posts. Those of the days 0 and 9 are gone
    assert_eq!(tidy(&mut w), [2, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14]);
    // A clock that was wrong for a moment costs nothing
    let mut w = casa();
    for day in [0, 1, 4000, 4001] {
        let now = days_later(&w, day);
        w.n.keep(0, LOBBY, NOBODY, b"hello", now, &mut w.disk).unwrap();
    }
    assert_eq!(tidy(&mut w), [1, 2, 3, 4]);
}

/// Whoever gets the place of a deleted account must not get its messages.
#[test]
fn old_posts_never_get_a_new_author() {
    let mut w = casa();
    let carol = w.n.who(&[3; 6]).unwrap();
    w.dm(3, "Carol wrote this");
    w.dm(1, "M carol only for Carol");
    w.dm(1, "C 1");
    w.dm(1, "Alice wrote this");
    let (last, name) = (w.n.last_id, [b'z'; 12]);
    let before = w.disk.clone();
    let mut again = w.restart();
    assert_eq!(again.n.all().count(), 3);
    // The same person again changes nothing
    assert!(again.n.save(&mut again.disk, b'U', &[&[carol, MEMBER], &[3; 32], &name]));
    assert_eq!(again.n.all().count(), 3);
    assert!(again.n.save(&mut again.disk, b'U', &[&[carol, MEMBER], &[9; 32], &name]));
    for w in [&again.n, &World::on(again.disk.clone()).n] {
        assert_eq!(w.all().map(|m| m.id).collect::<Vec<_>>(), [last]);
    }
    // Nor does somebody's second radio
    let mut again = World::room(before);
    assert_eq!(again.n.all().count(), 3);
    assert!(again.n.save(&mut again.disk, b'A', &[&[carol, 0], &[9; 32], &[0; 8]]));
    assert_eq!(again.n.all().map(|m| m.id).collect::<Vec<_>>(), [last]);
}

/// Tidying copies the list while it writes to it, so nothing may move meanwhile.
#[test]
fn tidying_a_full_list_loses_nothing() {
    let mut w = casa();
    for i in 0..MESSAGES {
        let (room, to) = if i < MESSAGES - 200 { (LOBBY, NOBODY) } else { (MAIL, 1) };
        w.n.keep(0, room, to, format!("text {i}").as_bytes(), w.now, &mut w.disk).unwrap();
    }
    assert_eq!(w.n.message_count as usize, MESSAGES);
    for most in [u32::MAX, 15_000] {
        let mut disk = w.disk.clone();
        let mut node = Box::new(Node::new());
        node.boot(&mut disk, 7);
        let mut new = Mem::default();
        assert!(node.compact(&mut disk, &mut new, most));
        let mut node = Box::new(Node::new());
        node.boot(&mut new, 7);
        let all: Vec<_> = node.all().map(|m| m.id as usize).collect();
        // The newest ones, without a gap
        assert!(all.iter().rev().zip((1..=MESSAGES).rev()).all(|(a, b)| *a == b));
        assert!(all.len() == MESSAGES || (most == 15_000 && all.len() > 400), "{} {most}", all.len());
    }
}

// The log of #Public

/// The numbers that only one of two sketches has. The app needs Minisketch for this, which
/// finds them without knowing any candidates. The rest is the same: Berlekamp and Massey.
fn differences(sketch: &[u32], all: &[u32]) -> Option<Vec<u32>> {
    let times = crate::sync::times;
    let inverse = |a: u32| {
        let (mut r, mut p) = (1, a);
        for _ in 1..32 {
            p = times(p, p);
            r = times(r, p);
        }
        r
    };
    let mut sums = vec![0u32; sketch.len() * 2 + 1];
    for i in 1..sums.len() {
        sums[i] = if i % 2 == 1 { sketch[i / 2] } else { times(sums[i / 2], sums[i / 2]) };
    }
    let s = &sums[1..];
    let (mut c, mut b, mut l, mut m, mut last) = (vec![1u32], vec![1u32], 0usize, 1usize, 1u32);
    for n in 0..s.len() {
        let d = (0..=l).fold(0, |d, i| d ^ times(c.get(i).copied().unwrap_or(0), s[n - i]));
        if d == 0 {
            m += 1;
            continue;
        }
        let (old, k) = (c.clone(), times(d, inverse(last)));
        c.resize(c.len().max(b.len() + m), 0);
        for (i, x) in b.iter().enumerate() {
            c[i + m] ^= times(k, *x);
        }
        if 2 * l <= n {
            (l, b, last, m) = (n + 1 - l, old, d, 1);
        } else {
            m += 1;
        }
    }
    // Its roots are the inverses
    let root = |x: u32| c.iter().rev().fold(0, |v, k| times(v, inverse(x)) ^ k) == 0;
    let found: Vec<_> = all.iter().copied().filter(|x| root(*x)).collect();
    (found.len() == l && l <= sketch.len()).then_some(found)
}

/// Made with the real Minisketch d44dca4: 32 bits, implementation 0, 8 numbers.
#[test]
fn a_sketch_is_what_minisketch_makes() {
    let times = crate::sync::times;
    let mut sums = [0; 8];
    for x in [1, 2, 3, 0x8000_0000, 0xFFFF_FFFF, 0xDEAD_BEEF, 0x1234_5678] {
        let mut power = x;
        for s in &mut sums {
            *s ^= power;
            power = times(power, times(x, x));
        }
    }
    assert_eq!(sums, [0xB366_1768, 0xE32E_2FE5, 0x0562_A0FB, 0x0F70_DAD8, 0xC0C2_D642, 0xE8D9_EA2D, 0xEB7C_A373, 0x99AD_D251]);
}

#[test]
fn multiplication_in_the_field() {
    let times = crate::sync::times;
    let mut x = 5u32;
    let mut dice = || { x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223); x ^ x >> 15 };
    // x^31 times x is what is left of x^32
    assert_eq!((times(0x8000_0000, 2), times(1, 77), times(0, 77)), (0x8D, 77, 0));
    for _ in 0..200 {
        let (a, b, c) = (dice(), dice(), dice());
        assert_eq!((times(a, b), times(a, b ^ c)), (times(b, a), times(a, b) ^ times(a, c)));
        assert_eq!(times(times(a, b), c), times(a, times(b, c)));
        // As in every field of this size
        assert_eq!((0..32).fold(a, |p, _| times(p, p)), a);
    }
}

fn asks(w: &mut World, who: u8, q: &[u8], most: usize) -> Bytes {
    let mut out = Buf::new();
    (w.n.air, w.n.asked) = (HALL_AIR_MAX, [0; USERS]);
    assert!(w.n.ask(&[who; 32], &crate::sync::Question { text: q, sent: w.now.unix, most }, w.now, &mut w.disk, &mut out));
    assert!(out.get().len() <= most);
    Bytes(out.get().to_vec().into())
}

#[test]
fn a_channel_is_logged_and_never_pushed() {
    let mut w = casa();
    let now = w.now;
    let (date, users) = (w.n.date, w.n.user_count);
    // Off until somebody wants it
    assert!(!w.n.logs() && !w.hears(now.unix, b"Zoe: hello", now) && !w.dm(1, "K").contains("#Public"));
    assert!(w.n.set_log(false, &mut w.disk) && w.n.set_log(true, &mut w.disk) && w.n.logs());
    assert!(w.hears(now.unix, b"Zoe: hello\neverybody", now));
    // Clocks of strangers can be anything, and ours doesn't follow them
    assert!(w.hears(4_000_000_000, b"Max: from the future", now));
    assert!(w.n.date < 2_000_000_000 && w.n.date >= date);
    // The same packet again, as after a restart
    assert!(!w.hears(now.unix, b"Zoe: hello\neverybody", now));
    assert!(!w.hears(now.unix, b" \n ", now));
    let sent = w.sent.len();
    w.login(3);
    w.pass(3 * HOUR);
    assert!(w.sent[sent..].iter().all(|s| !s.3.contains("hello") && !s.3.contains("future")), "nobody asked for it");
    let mut w = w.restart();
    assert!(!w.hears(now.unix, b"Zoe: hello\neverybody", now) && w.n.date < 2_000_000_000);
    for who in [1, 2, 3] {
        assert!(w.dm(who, "K").contains("#Public\n"), "and no number of new ones");
        assert!(w.dm(who, "C #public").contains("To read it: R"));
        let log = w.dm(who, "R");
        assert!(log.contains(": Zoe: hello everybody") && log.contains(": Max: from the future"), "{log}");
        assert!(w.dm(who, "I want to write here").contains("only for reading"));
        w.dm(who, "C 1");
    }
    // Neither an app nor another room changes what it is
    let room = (0..ROOMS as u8).find(|i| w.n.is_log(*i)).unwrap();
    assert_eq!(asks(&mut w, 1, &[4, room, 0, 1, 0, 0, 0, b'x'], 156).take(2), [4, 3]);
    assert!(w.dm(1, "NEWROOM #public private").contains("already") && w.dm(1, ".P #public").contains(".P <name>"));
    let mut new = Mem::default();
    assert!(w.n.compact(&mut w.disk, &mut new, u32::MAX));
    let mut w = World::room(new);
    assert!(w.n.logs() && w.n.is_log(room) && !w.n.is_closed(room) && w.n.user_count == users);
    assert_eq!(w.n.in_room(0, room).count(), 2);
    // Switched off, it stays as it is, and goes on when it is switched on again
    assert!(w.n.set_log(false, &mut w.disk) && !w.hears(1, b"Zoe: hi", now));
    let mut new = Mem::default();
    assert!(w.n.compact(&mut w.disk, &mut new, u32::MAX));
    let mut w = World::room(new);
    assert!(!w.n.logs() && w.n.is_log(room) && w.n.in_room(0, room).count() == 2);
    assert!(w.n.set_log(true, &mut w.disk) && w.hears(1, b"Zoe: hi", now));
    assert_eq!(w.n.in_room(0, room).count(), 3);
    // Cut the power after every byte: a log is never a room to write in, or the reverse
    for power in 0..30 {
        let mut w = World::room(Mem { data: casa().disk.data, power: Some(power), flash: None, ..Mem::default() });
        w.n.set_log(true, &mut w.disk);
        w.disk.power = None;
        let mut w = w.restart();
        let there = (2..ROOMS as u8).find(|i| w.n.room_name(*i) == LOG_NAME);
        assert_eq!(there.is_some(), w.n.logs(), "{power}");
        assert!(there.is_none_or(|i| w.n.is_log(i)));
        assert!(w.n.open(b"Garden", &mut w.disk));
        let garden = (2..ROOMS as u8).find(|i| w.n.room_name(*i) == b"Garden").unwrap();
        assert!(!w.n.is_log(garden) && !w.n.is_closed(garden));
    }
}

#[test]
fn a_busy_channel_leaves_space_for_the_rest() {
    let mut w = casa();
    let start = w.now;
    let at = |i: u32| Now { ms: start.ms + i as u64 * 40_000, unix: start.unix + i * 40 };
    assert!(w.n.set_log(true, &mut w.disk));
    for i in 0..100 {
        w.n.keep(0, LOBBY, NOBODY, format!("post {i}").as_bytes(), at(i), &mut w.disk).unwrap();
    }
    for i in 100..MESSAGES as u32 * 2 {
        assert!(w.hears(at(i).unix, format!("Zoe: number {i}").as_bytes(), at(i)));
    }
    let count = |n: &Node, log: bool| n.all().filter(|m| (m.from == HEARD) == log).count();
    assert_eq!(count(&w.n, false), 100);
    // After tidying: a week, and at most a fifth of the space
    for (most, posts) in [(u32::MAX, 100), (20_000, 100)] {
        let (mut disk, mut new) = (w.disk.clone(), Mem::default());
        let mut n = Box::new(Node::new());
        n.boot(&mut disk, 7);
        assert!(n.compact(&mut disk, &mut new, most));
        *n = Node::new();
        n.boot(&mut new, 7);
        assert_eq!(count(&n, false), posts);
        let bytes: u32 = n.all().filter(|m| m.from == HEARD).map(|m| m.len as u32 + 5).sum();
        assert!(bytes > 3_000 && bytes <= most / 5, "{bytes}");
        let newest = at(MESSAGES as u32 * 2 - 1).unix;
        let oldest = n.all().find(|m| m.from == HEARD).map(|m| {
            let mut rec = [0; 20];
            new.read(m.at, &mut rec);
            u32at(&rec, 10)
        });
        assert!(oldest.unwrap() + 8 * 86_400 >= newest);
    }
    // Somebody who writes all the time gets a hundred an hour
    let mut w = casa();
    assert!(w.n.set_log(true, &mut w.disk));
    let kept = (0..500).filter(|i| w.hears(5, format!("Zoe: {i}").as_bytes(), Now { ms: 1000 + i, unix: 9 })).count();
    assert_eq!(kept, 100);
}

/// Two radios next to each other hear nearly the same. The rest takes few questions.
#[test]
fn an_app_gets_what_its_radio_missed_day_by_day() {
    let mut x = 3u32;
    let mut dice = move |n: u32| {
        x = x.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        (x >> 16) % n
    };
    let print = |date: u32, text: &str| u32::from_le_bytes(crate::sync::fingerprint(date, text.as_bytes()));
    let mut w = casa();
    assert!(w.n.set_log(true, &mut w.disk));
    let midnight = w.now.unix / 86_400 * 86_400;
    let first = midnight / 86_400;
    let (mut board, mut app) = (HashMap::new(), HashMap::new());
    let all = if MESSAGES > 2000 { 700 } else { 180 };
    for i in 0..all {
        let date = midnight + i * (7 * 86_400 / all) + dice(300);
        let text = format!("Zoe: message {i} {}", "la ".repeat(dice(20) as usize));
        // On two of the days one of them hears less
        let bad = matches!((date - midnight) / 86_400, 2 | 5);
        if !bad || dice(100) < 85 {
            app.insert(print(date, text.trim_end()), text.trim_end().to_string());
        }
        if !bad || dice(100) < 97 {
            let now = Now { ms: w.now.ms + (date - midnight) as u64 * 1000, unix: date };
            assert!(w.hears(date, text.trim_end().as_bytes(), now));
            board.insert(print(date, text.trim_end()), text.trim_end().to_string());
        }
    }
    let room = (0..ROOMS as u8).find(|i| w.n.is_log(*i)).unwrap();
    let dates: HashMap<u32, u32> = w.n.all().filter(|m| m.from == HEARD).copied().collect::<Vec<_>>().iter().map(|m| {
        let mut rec = [0; 260];
        w.disk.read(m.at, &mut rec);
        (print(u32at(&rec, 10), core::str::from_utf8(&rec[14..3 + rec[1] as usize]).unwrap()), u32at(&rec, 10))
    }).collect();
    let missing: HashSet<u32> = board.keys().filter(|k| !app.contains_key(k)).copied().collect();
    let extra: HashSet<u32> = app.keys().filter(|k| !board.contains_key(k)).copied().collect();
    assert!(missing.len() > 3 && !extra.is_empty());
    let day = |k: &u32, dates: &HashMap<u32, u32>| dates.get(k).map(|d| (d - midnight) / 86_400);
    let mut questions = 1;
    // Which days differ? By flood, the answer has space for fewer of them
    let q = [&[7, room][..], &(first as u16).to_le_bytes(), &0x7Fu16.to_le_bytes()].concat();
    let mut few = asks(&mut w, 3, &q, 20);
    assert_eq!((few.u8(), few.take(2)), (7, vec![0b111, 0]));
    let mut b = asks(&mut w, 3, &q, 96);
    assert_eq!((b.u8(), b.take(2)), (7, vec![0x7F, 0]));
    // The dates of what only the app has
    let own: HashMap<u32, u32> = extra.iter().map(|k| (*k, 0)).collect();
    let mut wanted = vec![];
    for d in 0..7u32 {
        let (count, check) = (b.var() as usize, u32at(&b.take(4), 0));
        let there: Vec<u32> = board.keys().filter(|k| day(k, &dates) == Some(d)).copied().collect();
        assert_eq!((count, check), (there.len(), there.iter().fold(0, |a, k| a ^ k)));
        let mine: Vec<u32> = there.iter().filter(|k| app.contains_key(k)).copied().collect();
        if mine.len() == count {
            continue;
        }
        questions += 1;
        let q = [&[8, room][..], &(midnight + d * 86_400).to_le_bytes(), &(midnight + (d + 1) * 86_400).to_le_bytes()].concat();
        let mut s = asks(&mut w, 3, &q, 156);
        assert_eq!((s.u8(), s.var() as usize, s.0.len()), (8, count, 38 * 4));
        let mut sums: Vec<u32> = (0..38).map(|_| u32at(&s.take(4), 0)).collect();
        // With what the app has of that day, also what the board never heard
        let mine = mine.iter().chain(own.keys());
        for k in mine.clone() {
            let mut power = *k;
            for s in &mut sums {
                *s ^= power;
                power = crate::sync::times(power, crate::sync::times(*k, *k));
            }
        }
        let universe: Vec<u32> = there.iter().chain(own.keys()).copied().collect();
        let found = differences(&sums, &universe).expect("fewer than 38");
        let news: HashSet<u32> = found.iter().filter(|k| !own.contains_key(k)).copied().collect();
        assert_eq!(news, there.iter().filter(|k| missing.contains(k)).copied().collect());
        assert_eq!(found.len() - news.len(), own.len());
        wanted.extend(news);
    }
    // And only their texts
    while !wanted.is_empty() {
        questions += 1;
        let some = &wanted[..wanted.len().min(33)];
        let mut q = vec![2, room, 1 | 8, 0, some.len() as u8];
        q.extend(some.iter().flat_map(|k| k.to_le_bytes()));
        assert!(q.len() <= 143);
        let mut b = asks(&mut w, 3, &q, 156);
        b.take(2);
        let mut date = 0u32;
        while !b.0.is_empty() {
            b.var();
            assert_eq!(b.u8(), HEARD);
            let z = b.var();
            date = date.wrapping_add(((z >> 1) as i32 ^ -((z & 1) as i32)) as u32);
            let n = b.u8() as usize;
            let text = String::from_utf8(b.take(n)).unwrap();
            let k = print(date, &text);
            assert!(wanted.contains(&k));
            wanted.retain(|x| *x != k);
            app.insert(k, text);
        }
    }
    assert!(board.iter().all(|(k, t)| app.get(k) == Some(t)) && app.len() == board.len() + extra.len());
    println!("{} on the board, {} missing, {questions} questions", board.len(), missing.len());
    assert!(questions < 25);
    // Only for logs
    assert_eq!(asks(&mut w, 1, &[7, MAIL, 0, 0, 1, 0], 156).u8(), 255);
    assert_eq!(asks(&mut w, 1, &[8, LOBBY, 0, 0, 0, 0, 9, 9, 9, 9], 156).u8(), 255);
}

#[test]
fn a_log_goes_after_a_week() {
    let mut w = casa();
    assert!(w.n.set_log(true, &mut w.disk));
    let start = w.now;
    for day in 0..=20u32 {
        let now = Now { ms: start.ms + day as u64 * 86_400_000, unix: start.unix + day * 86_400 };
        // Somebody's clock is years behind, somebody else's ahead
        let date = [now.unix, 1_000_000_000 + day, 3_000_000_000 + day][if day < 19 { 0 } else { day as usize - 18 }];
        assert!(w.hears(date, format!("Zoe: day {day}").as_bytes(), now));
    }
    let mut new = Mem::default();
    assert!(w.n.compact(&mut w.disk, &mut new, u32::MAX));
    let mut w = World::room(new);
    let room = w.n.log_room().unwrap();
    let mut left = vec![];
    for m in w.n.all().filter(|m| m.room == room) {
        let mut rec = [0; 260];
        w.disk.read(m.at, &mut rec);
        left.push(String::from_utf8(rec[14..3 + rec[1] as usize].to_vec()).unwrap());
    }
    let days: Vec<_> = (13..=18).chain([20]).map(|d| format!("Zoe: day {d}")).collect();
    assert_eq!(left, days);
}

// Several radios with one account

/// The code in the answer to LINK.
fn code(answer: &str) -> String {
    let at = answer.find("LINK ").expect("a code") + 5;
    answer[at..].split_whitespace().take(2).collect::<Vec<_>>().join(" ")
}

/// Radio `new` gets the account of radio `old`.
fn link(w: &mut World, old: u8, new: u8) {
    // Whether there is enough airtime for all of this is another question
    w.n.air = HALL_AIR_MAX;
    let answer = w.dm(old, "LINK");
    w.login(new);
    w.n.air = HALL_AIR_MAX;
    let done = w.dm(new, &format!("LINK {}", code(&answer)));
    assert!(done.contains("belongs to"), "{answer} / {done}");
    w.pass(60_000);
}

/// Key, name, level, flags, whose radio, and up to where they have everything.
type Known = (u8, [u8; 12], u8, u8, u8, [u32; ROOMS]);

/// Who everybody is, as the log knows it.
fn everybody(n: &Node) -> Vec<Known> {
    let all = n.users.iter().zip(n.marks.iter()).take(n.user_count as usize);
    all.map(|(u, m)| (u.key[0], u.name, u.kept(), u.flags, u.of, if u.is(GONE) { [0; ROOMS] } else { *m })).collect()
}

/// What the board remembers to save time has to be what a search through everything finds.
fn shortcuts(n: &Node) {
    for u in 0..n.user_count {
        let (me, marks) = (n.main(u), n.marks[u as usize]);
        for only in [None, Some(MAIL), Some(LOBBY), Some(2)] {
            let wanted = |r: u8| only.is_none_or(|o| o == r);
            let slow = n.messages[..n.message_count as usize].iter().find(|m| {
                let theirs = m.from != NOBODY && m.from != me && m.from != HEARD && (m.room != MAIL || m.to == me);
                theirs && !is_locked(m.room) && m.id > marks[m.room as usize] && wanted(m.room) && n.may_see(u, m.room)
            });
            assert_eq!(n.next_in(u, wanted).map(|m| m.id), slow.map(|m| m.id), "{u} {only:?}");
        }
    }
}

/// What has to be true whatever happened, also after a restart and after tidying up.
fn sound(w: &mut World) {
    let n = &w.n;
    shortcuts(n);
    for (i, u) in n.users.iter().enumerate().take(n.user_count as usize).filter(|(_, u)| u.of > 0) {
        let a = &n.users[u.of as usize - 1];
        assert!(a.of == 0 && !a.is(GONE) && !u.is(GONE) && u.name == [0; 12], "{i}");
        assert_eq!((u.kept(), u.flags), (a.kept(), a.flags), "{i}");
        assert!(!n.messages.iter().any(|m| m.id > 0 && m.from == i as u8), "{i}");
    }
    let live = everybody(n);
    let mut again = Box::new(Node::new());
    again.boot(&mut w.disk, 7);
    let before = everybody(&again);
    assert_eq!(before.len(), live.len());
    for (log, live) in before.iter().zip(&live) {
        assert_eq!((log.0, log.1, log.2, log.3, log.4), (live.0, live.1, live.2, live.3, live.4));
        // While several messages arrive, only the last one is noted
        assert!(log.5.iter().zip(live.5).all(|(log, live)| *log <= live), "{log:?} {live:?}");
    }
    let mut new = Mem::default();
    assert!(again.compact(&mut w.disk, &mut new, u32::MAX));
    let mut again = Box::new(Node::new());
    again.boot(&mut new, 7);
    assert_eq!(everybody(&again), before);
}

#[test]
fn one_account_on_two_radios() {
    let mut w = casa();
    let bob = w.n.who(&[2; 6]).unwrap();
    link(&mut w, 2, 8);
    sound(&mut w);
    // The answer comes also when there is little airtime left, unlike those to strangers
    w.login(9);
    let more = code(&w.dm(2, "LINK"));
    w.pass(60_000);
    w.n.air = HALL_AIR_MAX / 3;
    assert!(w.dm(9, &format!("LINK {more}")).contains("belongs to Bob"));
    w.n.air = HALL_AIR_MAX;
    assert!(w.dm(9, "UNLINK").starts_with("Done."));
    // Bob hears about it on the radio he had
    assert!(w.sent.iter().any(|s| s.1 == 2 && s.3.starts_with("One more radio has your account")));
    assert!(w.dm(8, "W").contains("Bob in Casa"));
    w.sent.clear();
    // Private messages come to both, once each
    w.dm(1, "M bob for both");
    w.pass(60_000);
    for radio in [2, 8] {
        assert_eq!(to(&w, radio).iter().filter(|t| t.contains("for both")).count(), 1, "{radio}");
    }
    // What he writes is his wherever he writes it, and doesn't come back to him
    w.sent.clear();
    w.dm(8, "from the second radio");
    w.dm(8, "M alice private from there");
    w.pass(60_000);
    assert!(to(&w, 1).iter().any(|t| t.contains("from the second radio")) && to(&w, 1).iter().any(|t| t.contains("private from there")));
    assert!(to(&w, 2).is_empty(), "{:?}", to(&w, 2));
    assert!(w.n.all().rev().take(2).all(|m| m.from == bob));
    // One radio is off. It gets everything later, and the other one right away
    w.unreachable.insert(2);
    w.sent.clear();
    w.dm(1, "M bob while one is off");
    w.pass(120_000);
    assert!(to(&w, 8).iter().any(|t| t.contains("while one is off")));
    // For the sender that is delivered
    assert_eq!(asks(&mut w, 1, &[6, 1, bob], 156).0.get(6), Some(&0));
    w.unreachable.clear();
    w.sent.clear();
    w.pass(2 * HOUR);
    assert!(to(&w, 2).iter().any(|t| t.contains("while one is off")) && !to(&w, 8).iter().any(|t| t.contains("while one is off")));
    sound(&mut w);
    // An app on either radio sees the same, under the same number
    let mut apps = [2, 8].map(App::new);
    for app in &mut apps {
        assert_eq!(asks(&mut w, app.who, &[1, 0], 156).take(4)[3], bob);
        app.sync(&mut w, &mut || false, 3);
        assert_eq!(app.has, app.truth(&mut w));
    }
    assert!(apps[0].has == apps[1].has && apps[0].has.len() >= 4);
    // What was read on one is read on the other
    let last = w.n.last_id;
    w.n.marks[bob as usize][LOBBY as usize] = 0;
    asks(&mut w, 8, &[&[5, LOBBY][..], &var(last)].concat(), 156);
    assert_eq!(w.n.marks[bob as usize][LOBBY as usize], last);
    // Nobody else sees that he has two
    assert_eq!(w.dm(1, "USERS").matches("ob").count(), 1);
    let two = w.n.who(&[8; 6]).unwrap();
    assert_eq!(asks(&mut w, 1, &[6, 1, two], 156).0.len(), 1);
}

#[test]
fn a_code_works_once_and_not_for_long() {
    let mut w = casa();
    let no = "That code is wrong or too old";
    w.login(8);
    assert!(w.dm(8, "LINK bob 123456").starts_with(no), "nobody asked for one");
    let first = code(&w.dm(2, "LINK"));
    let second = code(&w.dm(2, "LINK"));
    assert_ne!(first, second);
    assert!(w.dm(8, &format!("LINK {first}")).starts_with(no), "only the latest");
    assert!(w.dm(8, &format!("LINK {second}")).contains("belongs to Bob"));
    w.login(9);
    assert!(w.dm(9, &format!("LINK {second}")).starts_with(no), "only once");
    // Three wrong ones end it
    let third = code(&w.dm(2, "LINK"));
    for _ in 0..3 {
        assert!(w.dm(9, "LINK bob 111111").starts_with(no));
    }
    assert!(w.dm(9, &format!("LINK {third}")).starts_with(no));
    // And ten minutes
    let late = code(&w.dm(2, "LINK"));
    w.pass(11 * 60_000);
    assert!(w.dm(9, &format!("LINK {late}")).starts_with(no));
    // Somebody else's name doesn't fit
    let bobs = code(&w.dm(2, "LINK"));
    assert!(w.dm(9, &format!("LINK alice {}", bobs.split(' ').nth(1).unwrap())).starts_with(no));
    // A radio with an account stays what it is
    assert!(w.dm(3, &format!("LINK {bobs}")).contains("has an account already"));
    // And neither of these is a command
    let last = w.n.last_id;
    w.dm(3, "link the two pipes");
    w.dm(3, "unlink them again");
    assert_eq!(w.n.last_id, last + 2);
    // The codes of two boards have nothing in common, nor have two in a row
    let all: HashSet<String> = (0..50u32).flat_map(|seed| {
        let mut n = Box::new(Node::new());
        n.boot(&mut casa().disk, seed);
        n.mix(&seed.to_le_bytes());
        [0; 4].map(|_| { let mut r = Buf::new(); n.give_code(0, 0, &mut r); code(core::str::from_utf8(r.get()).unwrap()) })
    }).collect();
    assert!(all.len() >= 199);
}

#[test]
fn a_lost_radio_loses_the_account() {
    // The first one is lost: the second takes its place
    let mut w = casa();
    let bob = w.n.who(&[2; 6]).unwrap();
    w.dm(2, "Bob was here");
    link(&mut w, 2, 8);
    let list = w.dm(8, "LINK");
    assert!(list.contains("1 02020202, 2 08080808 (this one)") && list.ends_with("If you lost radio 1: UNLINK 1"), "{list}");
    w.unreachable.insert(2);
    w.dm(1, "M bob on its way to both");
    w.pass(120_000);
    assert!(w.dm(8, "UNLINK 1").starts_with("Done. That radio"));
    sound(&mut w);
    w.unreachable.clear();
    w.sent.clear();
    w.dm(1, "M bob after that");
    w.pass(6 * HOUR);
    assert!(to(&w, 2).is_empty(), "{:?}", to(&w, 2));
    assert!(to(&w, 8).iter().any(|t| t.contains("after that")));
    assert_eq!(w.n.who(&[8; 6]), Some(bob));
    assert!(w.dm(8, "W").contains("Bob in Casa") && w.dm(1, "K").contains("Casa"));
    assert!(w.n.all().any(|m| m.from == bob && m.room != MAIL));
    // It is a stranger now, and what it asks for by an app stays without an answer
    assert_eq!(w.n.who(&[2; 6]), None);
    let mut out = Buf::new();
    assert!(!w.n.ask(&[2; 32], &crate::sync::Question { text: &[1, 0], sent: w.now.unix, most: 156 }, w.now, &mut w.disk, &mut out));
    assert!(w.dm(8, "UNLINK").contains("only this radio"));

    // The second one is lost, or leaves by itself
    for (by, what) in [(2, "UNLINK 2"), (8, "UNLINK")] {
        let mut w = casa();
        link(&mut w, 2, 8);
        assert!(w.dm(2, "UNLINK 3").contains("no radio with that number"));
        assert!(w.dm(by, what).starts_with("Done."));
        sound(&mut w);
        assert!(w.n.who(&[8; 6]).is_none() && w.dm(2, "W").contains("Bob"));
        // The same radio can come back
        link(&mut w, 2, 8);
        sound(&mut w);
        assert_eq!(w.n.user_count, 4);
    }

    // The only one is lost: the sysop gives a code for the new one
    let mut w = casa();
    w.dm(2, "Bob was here");
    assert!(w.dm(3, "LINK bob").contains("Only the sysop") && w.n.last_id == 1, "for nobody else, and not a post");
    let bobs = code(&w.dm(1, "LINK bob"));
    w.login(8);
    assert!(w.dm(8, &format!("LINK {bobs}")).contains("belongs to Bob"));
    assert!(w.dm(8, "UNLINK 1").starts_with("Done."));
    sound(&mut w);
    assert!(w.n.who(&[2; 6]).is_none() && w.dm(8, "W").contains("Bob"));
}

#[test]
fn all_radios_are_what_the_account_is() {
    let mut w = casa();
    link(&mut w, 3, 8);
    // Carol is a guest, who can't have more than two
    assert!(w.dm(3, "LINK").starts_with("No more radios: 2 at most."));
    assert!(!w.dm(8, "K").contains("Casa"));
    // As a user she sees the private room on both, and only the latest posts come
    for i in 0..30 {
        w.n.keep(0, 2, NOBODY, format!("old {i}").as_bytes(), w.now, &mut w.disk);
    }
    w.sent.clear();
    assert!(w.dm(1, "ADD carol user").contains("is a user now"));
    sound(&mut w);
    w.pass(HOUR);
    for radio in [3, 8] {
        assert_eq!(to(&w, radio).iter().filter(|t| t.contains("old ")).count(), 10, "{radio}");
        assert!(w.dm(radio, "K").contains("Casa"));
    }
    for (n, new) in (3..=8).zip(20..) {
        assert_eq!(w.n.radios(2).count(), n - 1);
        link(&mut w, 8, new);
    }
    assert!(w.dm(3, "LINK").starts_with("No more radios: 8 at most."));
    sound(&mut w);
    // Banned with one word, on all of them
    assert!(w.dm(1, "BAN carol").contains("is banned"));
    sound(&mut w);
    w.sent.clear();
    w.dm(1, "M carol nobody gets this");
    for radio in [3, 8, 20] {
        assert_eq!(w.dm(radio, "hello?"), "");
    }
    w.pass(HOUR);
    assert!(w.sent.iter().all(|s| s.1 == 1 || s.1 == 2));
    // The password for the owner makes only that radio the sysop's
    let mut w = casa();
    link(&mut w, 1, 8);
    assert!(w.dm(1, "H").contains("NEWROOM") && !w.dm(8, "H").contains("NEWROOM"));
    w.n.login(&[8; 32], Role::Owner, &mut w.disk);
    w.pass(5_000);
    assert!(w.dm(8, "H").contains("NEWROOM"));
    sound(&mut w);
}

/// Cut the power after every byte: afterwards it either happened or it didn't.
#[test]
fn a_power_failure_never_splits_an_account() {
    let mut w = casa();
    link(&mut w, 2, 8);
    let start = w.disk.data.clone();
    let before = everybody(&w.n);
    for what in ["UNLINK 1", "UNLINK 2", "UNLINK"] {
        for power in 0..60 {
            let mut w = World::room(Mem { data: start.clone(), power: Some(power), flash: None, ..Mem::default() });
            w.dm(2, what);
            w.disk.power = None;
            let mut w = w.restart();
            sound(&mut w);
            let radios = [2, 8].map(|r| w.n.who(&[r; 6]).is_some());
            assert!(radios[0] || radios[1], "{what} {power}");
            assert!(radios != [true, true] || everybody(&w.n)[..2] == before[..2], "{what} {power}");
            let left = if radios[0] { 2 } else { 8 };
            assert!(w.dm(left, "W").contains("Bob"));
        }
    }
}

/// Whatever people do in whatever order, it is the same after a restart.
#[test]
fn radios_come_and_go() {
    for seed in 1..=8u32 {
        let mut x = seed.wrapping_mul(2_654_435_761);
        let mut dice = move |n: u32| {
            x = x.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (x >> 16) % n
        };
        let mut w = casa();
        let mut last = String::from("bob 111111");
        for step in 0..160 {
            let radio = 1 + dice(9) as u8;
            let name = ["alice", "bob", "carol", "dora"][dice(4) as usize];
            match dice(13) {
                0..=2 => {
                    let answer = w.dm(radio, "LINK");
                    if answer.contains(": LINK ") {
                        last = code(&answer);
                    }
                }
                3..=5 => _ = w.dm(radio, &format!("LINK {last}")),
                6 => _ = w.dm(radio, "UNLINK"),
                7 => _ = w.dm(radio, &format!("UNLINK {}", 1 + dice(3))),
                8 => _ = w.dm(1, &format!("{} {name}", ["BAN", "UNBAN", "ADD"][dice(3) as usize])),
                9 => _ = w.dm(1, &format!("ADD {name} {}", ["guest", "user", "admin", "permguest"][dice(4) as usize])),
                10 => _ = w.dm(radio, "REGISTER dora"),
                11 => {
                    w.dm(radio, &format!("step {step}"));
                    w.dm(radio, &format!("M {name} letter {step}"));
                }
                _ => {
                    w = World::room(w.disk);
                    w.login(1);
                }
            }
            w.pass(20_000);
            sound(&mut w);
            // Every radio is on the list once at most, and every name too
            let all: Vec<_> = w.n.users.iter().take(w.n.user_count as usize).filter(|u| !u.is(GONE)).collect();
            assert_eq!(all.iter().map(|u| u.key).collect::<HashSet<_>>().len(), all.len());
            let names: Vec<_> = all.iter().filter(|u| u.of == 0).map(|u| u.name.to_ascii_lowercase()).collect();
            assert_eq!(names.iter().collect::<HashSet<_>>().len(), names.len());
        }
    }
}

/// Something is on its way to the radio that was lost, and it even confirms that. The one
/// that took its place still has to get it.
#[test]
fn a_lost_radio_confirms_nothing_for_the_next_one() {
    let mut w = casa();
    link(&mut w, 2, 8);
    let (bob, two) = (w.n.who(&[2; 6]).unwrap(), w.n.who(&[8; 6]).unwrap());
    let mail = |w: &World| w.n.marks[bob as usize][MAIL as usize];
    w.n.keep(0, MAIL, bob, b"important", w.now, &mut w.disk).unwrap();
    let (id, before) = (w.n.last_id, mail(&w));
    w.n.reply(&[2; 32], b"important", About { user: bob, room: MAIL, read: id, from: 0, ..ANSWER });
    let mut r = Buf::new();
    w.n.unlink(two, Some(1), &mut w.disk, &mut r);
    assert!(r.get().starts_with(b"Done."));
    w.n.delivered(&mut w.disk);
    assert_eq!((mail(&w), w.n.who(&[8; 6])), (before, Some(bob)));
    w.sent.clear();
    w.pass(60_000);
    assert!(to(&w, 8).iter().any(|t| t.contains("important")) && mail(&w) == id);
}

/// Whoever has a stolen radio may have asked for a code just before it was removed.
#[test]
fn a_code_ends_with_the_radio_that_asked_for_it() {
    let no = "That code is wrong or too old";
    for (thief, owner, what) in [(2, 8, "UNLINK 1"), (8, 2, "UNLINK 2")] {
        let mut w = casa();
        link(&mut w, 2, 8);
        w.n.air = HALL_AIR_MAX;
        let stolen = code(&w.dm(thief, "LINK"));
        assert!(w.dm(owner, what).starts_with("Done."));
        for radio in [thief, 9] {
            w.login(radio);
            assert!(w.dm(radio, &format!("LINK {stolen}")).starts_with(no), "{what} {radio}");
        }
        sound(&mut w);
    }
    // The same after a ban, also when that is over
    let mut w = casa();
    let bobs = code(&w.dm(2, "LINK"));
    w.dm(1, "BAN bob");
    w.dm(1, "UNBAN bob");
    w.login(9);
    assert!(w.dm(9, &format!("LINK {bobs}")).starts_with(no));
}

/// The sysop's password was given on the second radio only. An admin still can't do
/// anything to that account.
#[test]
fn the_sysop_is_the_sysop_on_any_radio() {
    let mut w = casa();
    w.dm(1, "ADD carol admin");
    link(&mut w, 2, 8);
    w.n.login(&[8; 32], Role::Owner, &mut w.disk);
    w.pass(5_000);
    assert!(w.dm(8, "H").contains("NEWROOM") && !w.dm(2, "H").contains("NEWROOM"));
    assert!(w.dm(3, "BAN bob").contains("you can't ban them"));
    assert!(w.dm(3, "ADD bob guest").contains("only the sysop can change that"));
    w.dm(3, "V bob");
    // Nor can another sysop
    assert!(w.dm(1, "ADD bob guest").contains("only the sysop can change that"));
    assert!(w.dm(1, ".A bob").contains("You can't do that"));
    assert!(w.dm(2, "W").contains("Bob in Casa") && w.dm(8, "H").contains("NEWROOM"));
    sound(&mut w);
}

/// Somebody records what a radio sent, and sends it again after the board restarted. The
/// radio part refuses whatever isn't newer than `last_sent` says.
#[test]
fn a_recorded_unlink_works_once() {
    for (by, what) in [(8u8, "UNLINK 1"), (2, "UNLINK"), (8, "UNLINK"), (2, "UNLINK 2")] {
        let mut w = casa();
        link(&mut w, 2, 8);
        let other = 10 - by;
        // Every radio has a clock of its own
        w.clock = 1_000;
        w.dm(other, "PING");
        let others = w.n.last_sent(&[other; 32]);
        w.clock = 5_000;
        assert!(w.dm(by, what).starts_with("Done."));
        let sent = w.clock;
        for _ in 0..2 {
            assert_eq!((w.n.last_sent(&[by; 32]), w.n.last_sent(&[other; 32])), (sent, others), "{by} {what}");
            w = w.restart();
        }
        sound(&mut w);
    }
}

/// Days of the log are remembered, because apps ask for them again and again.
#[test]
fn days_are_remembered_and_right() {
    let mut w = casa();
    let day = |n: u32| 20_000 * 86_400 + n * 86_400;
    w.now.unix = day(8);
    assert!(w.n.set_log(true, &mut w.disk));
    let room = w.n.log_room().unwrap();
    let mut x = 77u32;
    let mut dice = move |n: u32| { x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223); (x >> 8) % n };
    let (mut again, mut full) = (0, 0);
    for i in 0..MESSAGES as u32 * 2 {
        // Some clocks are years behind, or a little ahead
        let date = match dice(40) { 0 => 5, 1 => day(3) - 1, 2 => day(30), 3 => day(9 + i / 400), _ => day(1 + i / 400) + dice(86_400) };
        w.now.ms += 40_000;
        assert!(w.hears(date, format!("Zoe: number {i}").as_bytes(), w.now));
        match dice(200) {
            0 => {
                let some: Vec<_> = w.n.all().filter(|m| m.from == HEARD).copied().collect();
                let m = some[dice(some.len() as u32) as usize];
                assert!(w.n.erase(&m, &mut w.disk));
            }
            1 => {
                let mut again = Box::new(Node::new());
                again.boot(&mut w.disk, 7);
                w.n = again;
            }
            _ => {}
        }
        if dice(10) > 0 {
            continue;
        }
        // Mostly the last week, as an app does
        let (first, which) = if dice(4) == 0 { (20_000 + dice(12), dice(0xFFFF) as u16 | 1) } else { (20_000 + i / 400, 0xFF) };
        let had = w.n.days_from;
        (w.n.air, w.n.asked) = (HALL_AIR_MAX, [0; USERS]);
        let mut a = asks(&mut w, 1, &[&[7, room][..], &(first as u16).to_le_bytes(), &which.to_le_bytes()].concat(), 156);
        if had > 0 && w.n.days_from == had { again += 1 } else { full += 1 }
        assert_eq!(a.u8(), 7);
        let done = a.take(2);
        assert_eq!(u16::from_le_bytes([done[0], done[1]]), which);
        for d in (0..16).filter(|d| which >> d & 1 == 1) {
            let of: Vec<u32> = w.n.all().filter(|m| m.from == HEARD).copied().collect::<Vec<_>>().iter().filter_map(|m| {
                let mut rec = [0; 260];
                w.disk.read(m.at, &mut rec);
                let date = u32at(&rec, 10);
                (date / 86_400 == first + d).then(|| u32::from_le_bytes(crate::sync::fingerprint(date, &rec[14..3 + rec[1] as usize])))
            }).collect();
            assert_eq!((a.var() as usize, u32at(&a.take(4), 0)), (of.len(), of.iter().fold(0, |a, k| a ^ k)), "{i} {first} {d}");
        }
    }
    assert!(again > 20 && full > 20, "{again} {full}");
}

/// Chips wear out, and don't say so. While tidying, whole pages are written at once.
#[test]
fn a_broken_byte_is_noticed() {
    let mut disk = Mem::chip(16);
    let mut n = Box::new(Node::new());
    assert!(disk.flash.as_mut().unwrap().open());
    n.boot(&mut disk, 7);
    let now = Now { ms: 0, unix: 1_800_000_000 };
    for i in 0..30 {
        n.keep(0, LOBBY, NOBODY, format!("post {i}").as_bytes(), now, &mut disk).unwrap();
    }
    let ids = |n: &Node| n.all().map(|m| m.id).collect::<Vec<_>>();
    let all = ids(&n);
    // In the other half, in the middle of the second page
    disk.flash.as_mut().unwrap().chip().broken = Some(9 * 4096 + 300);
    assert!(!disk.flash.as_mut().unwrap().tidy(&mut n));
    let mut again = Box::new(Node::new());
    assert!(disk.flash.as_mut().unwrap().open());
    again.boot(&mut disk, 7);
    assert_eq!(ids(&again), all);
    // The same for a single message
    let end = again.log_size();
    disk.flash.as_mut().unwrap().chip().broken = Some(4096 + end as usize + 20);
    assert!(again.keep(0, LOBBY, NOBODY, b"another one, longer than that", now, &mut disk).is_none());
    assert_eq!(ids(&again), all);
}

/// A room can be busier than the airtime allows. Private messages overtake it, also those
/// for somebody else.
#[test]
fn private_messages_overtake_a_busy_room() {
    let mut w = casa();
    for i in 10..30u8 {
        let u = w.n.user_count;
        assert!(w.n.save(&mut w.disk, b'U', &[&[u, MEMBER], &[i; 32], format!("user{i}").as_bytes()]));
        assert!(w.n.save(&mut w.disk, b'F', &[&[u, USER]]));
    }
    for i in 0..60 {
        w.n.keep(0, 2, NOBODY, format!("post {i}").as_bytes(), w.now, &mut w.disk).unwrap();
    }
    w.pass(HOUR);
    let (bob, last) = (w.n.who(&[2; 6]).unwrap(), w.n.who(&[29; 6]).unwrap());
    for to in [bob, last] {
        w.n.keep(0, MAIL, to, b"Come home", w.now, &mut w.disk).unwrap();
    }
    w.sent.clear();
    w.pass(10 * 60_000);
    let mail: Vec<u8> = w.sent.iter().filter(|s| s.3.contains("Come home")).map(|s| s.1).collect();
    assert!(mail.len() == 2 && mail.contains(&2) && mail.contains(&29), "{:?}", w.sent);
    w.pass(24 * HOUR);
    assert!(w.sent.iter().filter(|s| s.3.contains("post ")).count() > 500, "and the room goes on");
}

/// Five days with so many people, who all are users in one private room, and write between
/// 7 and 23 o'clock. `off` percent of them have their radio off at any time, and what they
/// miss counts from when they switch it on.
fn five_days(people: u8, posts: u32, letters: u32, off: u32) -> String {
    let mut w = casa();
    for i in 0..people {
        if i >= w.n.user_count {
            // Contact 40 of the simulated radio is a repeater
            let key = [i + if i >= 36 { 5 } else { 4 }; 32];
            assert!(w.n.save(&mut w.disk, b'U', &[&[i, MEMBER], &key, format!("user{i}").as_bytes()]));
        }
        assert!(w.n.save(&mut w.disk, b'F', &[&[i, USER]]));
    }
    w.sent.clear();
    let key = |w: &World, i: u8| w.n.users[i as usize].key[0];
    let mut x = 9u32;
    let mut dice = move |n: u32| { x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223); (x >> 8) % n };
    let (start, day, all) = (w.now.ms, 24 * HOUR, people as u32 * (posts + letters));
    let mut plan: Vec<(u64, bool)> = (0..5 * all).map(|i| ((i / all) as u64 * day + 7 * HOUR + dice(16 * 3600) as u64 * 1000, i % all < people as u32 * posts)).collect();
    plan.sort();
    // Who still waits for which message, and since when
    let (mut waits, mut refused, mut back) = (HashMap::new(), 0, vec![]);
    for (n, (at, post)) in plan.into_iter().enumerate() {
        if dice(10) == 0 {
            let now = (0..people).filter(|_| dice(100) < off).map(|i| key(&w, i)).collect();
            let before = core::mem::replace(&mut w.unreachable, now);
            back.extend(before.difference(&w.unreachable).map(|k| (*k, w.now.ms)));
        }
        w.pass((start + at).saturating_sub(w.now.ms));
        let (by, text) = (dice(people as u32) as u8, format!("<{n}> {}", &"a usual message with some words in it, but not too long"[..20 + dice(30) as usize]));
        let to = (by + 1 + dice(people as u32 - 1) as u8) % people;
        if !post && w.n.mail_full(by, to).is_some() {
            refused += 1;
            continue;
        }
        w.n.keep(by, if post { 2 } else { MAIL }, if post { NOBODY } else { to }, text.as_bytes(), w.now, &mut w.disk).unwrap();
        for i in (0..people).filter(|i| if post { *i != by } else { *i == to }) {
            waits.insert((n, key(&w, i)), (w.now.ms, post));
        }
        w.pass(1000);
    }
    w.pass((start + 5 * day).saturating_sub(w.now.ms));
    let (total, sent) = (waits.len(), w.sent.len() / 5);
    if off > 0 {
        back.extend(w.unreachable.drain().map(|k| (k, w.now.ms)));
        w.pass(day);
    }
    let mut took = [vec![], vec![]];
    // The last attempt is the one that arrived
    for (t, who, _, text) in w.sent.iter().rev() {
        let n = text.split_once('<').and_then(|t| t.1.split_once('>')).and_then(|t| t.0.parse().ok());
        if let Some((since, post)) = n.and_then(|n| waits.remove(&(n, *who))) {
            let on = back.iter().filter(|(k, on)| k == who && on <= t).map(|b| b.1).max().unwrap_or(0);
            took[post as usize].push((t - on.max(since)) / 60_000);
        }
    }
    let arrived = took[0].len() + took[1].len();
    let [mail, room] = took.map(|mut t| {
        t.sort();
        t.get(t.len() * 95 / 100).map_or("-".into(), |m| if *m < 120 { format!("{m} min") } else { format!("{} h", m / 60) })
    });
    let people = if off > 0 { format!("{people}, {off}% switched off") } else { people.to_string() };
    format!("| {people} | {posts} | {letters} | {sent} | {mail} | {room} | {}% | {refused} |", arrived * 100 / total)
}

/// Prints how many people one board can bring their messages to by itself:
/// cargo test --release --features medium five_days -- --ignored --nocapture
#[test]
#[ignore]
fn five_days_with_more_and_more_people() {
    println!("| People | Posts each a day | Private each a day | Sent a day | Private: 95% within | Posts: 95% within | Arrived | Refused, board full |\n|---|--:|--:|--:|--:|--:|--:|--:|");
    let all = [(5, 6, 2, 0), (5, 6, 2, 30), (10, 6, 2, 0), (15, 3, 2, 0), (20, 2, 2, 0), (20, 6, 2, 0), (40, 6, 2, 0), (100, 0, 3, 0), (240, 0, 1, 0), (240, 0, 3, 0)];
    let runs = all.map(|(people, posts, letters, off)| std::thread::spawn(move || five_days(people, posts, letters, off)));
    for r in runs {
        println!("{}", r.join().unwrap());
    }
}

/// What takes the memory: cargo test --features medium how_large -- --ignored --nocapture
#[test]
#[ignore]
fn how_large() {
    println!("all {}: accounts {}, marks {}, messages {}, waiting to be sent {}, statistics {}", size_of::<Node>(), USERS * size_of::<User>(),
        USERS * ROOMS * 4, MESSAGES * size_of::<Message>(), QUEUE * size_of::<Out>(), size_of::<Mesh>());
}

/// What the app asks about rooms: number, kind, oldest, newest, name.
fn rooms(w: &mut World, who: u8) -> Vec<(u8, u8, String)> {
    // As whatever app this person has
    let app = w.n.users.iter().any(|u| u.key[0] == who && u.is(APP)) as u8;
    let mut b = asks(w, who, &[1, 0, app], 156);
    b.take(11);
    let mut all = vec![];
    while b.0.len() > 5 {
        let (room, kind, _, _, _) = (b.u8(), b.u8(), b.var(), b.var(), b.var());
        let len = b.u8() as usize;
        if len == 0 {
            break;
        }
        all.push((room, kind, String::from_utf8(b.take(len)).unwrap()));
    }
    all
}

fn texts(w: &mut World, room: u8) -> Vec<String> {
    let all: Vec<_> = w.n.all().filter(|m| m.room == room).copied().collect();
    all.iter().map(|m| {
        let mut rec = [0; 260];
        w.disk.read(m.at, &mut rec);
        String::from_utf8_lossy(&rec[14..3 + rec[1] as usize]).into()
    }).collect()
}

/// A channel like any other, and the board has what somebody missed. Luca's idea.
#[test]
fn a_channel_that_the_board_remembers() {
    let mut w = casa();
    w.dm(3, "REGISTER gina");
    let (key, other) = ([7u8; 16], [8u8; 16]);
    assert!(w.n.channel(0).is_none() && w.n.set_log(true, &mut w.disk));
    assert!(w.n.set_channel(b"boat", Some(&key), true, &mut w.disk) && w.n.set_channel(b"#krakow", Some(&other), false, &mut w.disk));
    let (public, boat, krakow) = (w.n.channel(0).unwrap(), w.n.channel(1).unwrap(), w.n.channel(2).unwrap());
    assert_eq!((public.1, public.2, boat.1, boat.2, krakow.1, krakow.2), (PUBLIC_KEY, false, key, true, other, false));
    assert!(w.n.channel(3).is_none() && w.n.channel(9).is_none());
    // Users see all of them, guests not the private one
    let of = |w: &mut World, who| rooms(w, who).into_iter().filter(|r| r.1 & 2 > 0).map(|r| (r.0, r.1, r.2)).collect::<Vec<_>>();
    assert_eq!(of(&mut w, 2), [(public.0, 2, "#Public".into()), (boat.0, 3, "boat".into()), (krakow.0, 2, "#krakow".into())]);
    assert_eq!(of(&mut w, 3), [(public.0, 2, "#Public".into()), (krakow.0, 2, "#krakow".into())]);
    // The same for the key, which strangers don't get at all
    for (who, room, gets) in [(2, boat.0, Some(key)), (3, boat.0, None), (2, public.0, Some(PUBLIC_KEY)), (3, krakow.0, Some(other)), (2, LOBBY, None), (2, 2, None), (2, 99, None)] {
        let mut a = asks(&mut w, who, &[9, room], 156);
        match gets {
            Some(k) => assert_eq!((a.u8(), a.take(16)), (9, k.to_vec())),
            None => assert_eq!(a.u8(), 255, "{who} {room}"),
        }
    }
    let now = w.now;
    assert!(w.n.heard(boat.0, now.unix, b"Bob: the engine is broken", now, &mut w.disk));
    assert!(w.n.heard(krakow.0, now.unix, b"Zoe: who is near the castle?", now, &mut w.disk));
    assert!(!w.n.heard(2, now.unix, b"Bob: not a channel", now, &mut w.disk) && !w.n.heard(99, now.unix, b"Bob: nowhere", now, &mut w.disk));
    // With the normal app one can read it in the room of the board, but not write there
    assert!(w.dm(2, "C boat").contains("what the radio heard") && w.dm(2, "R").contains("the engine is broken"));
    assert!(w.dm(2, "Is it?").contains("only for reading"));
    assert!(w.dm(3, "C boat").is_empty() || !w.dm(3, "R").contains("engine"));
    assert!(!w.dm(3, "K").contains("boat"));
    // Nobody gets it without asking
    w.sent.clear();
    w.pass(3 * HOUR);
    assert!(!w.sent.iter().any(|s| s.3.contains("engine") || s.3.contains("castle")), "{:?}", w.sent);
    // All of it survives a restart and tidying
    let before: Vec<_> = (0..6).map(|n| w.n.channel(n)).collect();
    for tidy in [false, true] {
        if tidy {
            let mut new = Mem::default();
            assert!(w.n.compact(&mut w.disk, &mut new, u32::MAX));
            w.disk = new;
        }
        w = World::room(w.disk);
        assert_eq!((0..6).map(|n| w.n.channel(n)).collect::<Vec<_>>(), before);
        assert_eq!(texts(&mut w, boat.0), ["Bob: the engine is broken"]);
        assert!(!w.n.may_see(2, boat.0) && w.n.may_see(1, boat.0));
    }
    // Somebody had to go, so there is a new key. What was said stays
    assert!(w.n.set_channel(b"BOAT", Some(&[9; 16]), false, &mut w.disk));
    assert_eq!(w.n.channel(1), Some((boat.0, [9; 16], true)), "and it is still private");
    // No longer listening
    assert!(w.n.set_channel(b"boat", None, false, &mut w.disk) && w.n.channel(1).is_none());
    assert!(!w.n.heard(boat.0, now.unix + 1, b"Bob: hello?", now, &mut w.disk) && w.n.is_closed(boat.0));
    assert_eq!(asks(&mut w, 2, &[9, boat.0], 156).u8(), 255);
    assert_eq!(texts(&mut w, boat.0).len(), 1);
    assert!(w.n.set_channel(b"boat", Some(&key), false, &mut w.disk));
    assert_eq!(w.n.channel(1), Some((boat.0, key, true)));
    // What doesn't work changes nothing
    for no in [&b"Casa"[..], b"Lobby", b"Mail", b"#public", b"", b"two words", b"sixteen letters!", b"a\nb"] {
        assert!(!w.n.set_channel(no, Some(&key), false, &mut w.disk), "{no:?}");
    }
    assert!(!w.n.set_channel(b"nothing", None, false, &mut w.disk));
    assert!(w.n.set_channel(b"three", Some(&key), false, &mut w.disk) && w.n.set_channel(b"four", Some(&key), true, &mut w.disk));
    assert!(!w.n.set_channel(b"five", Some(&key), false, &mut w.disk) && w.n.set_channel(b"four", Some(&other), true, &mut w.disk));
    sound(&mut w);
}

/// A busy #Public can't push out what was said on a private channel.
#[test]
fn a_private_channel_is_kept_like_a_room() {
    let mut w = casa();
    assert!(w.n.set_log(true, &mut w.disk) && w.n.set_channel(b"boat", Some(&[7; 16]), true, &mut w.disk));
    let boat = w.n.channel(1).unwrap().0;
    let start = w.now;
    let at = |hours: u32| Now { ms: start.ms + hours as u64 * HOUR, unix: start.unix + hours * 3600 };
    for i in 0..20 {
        assert!(w.n.heard(boat, at(i).unix, format!("Bob: number {i}").as_bytes(), at(i), &mut w.disk));
    }
    for i in 0..MESSAGES as u32 * 2 {
        assert!(w.hears(at(20 + i / 60).unix, format!("Zoe: number {i}").as_bytes(), at(20 + i / 60)));
    }
    assert_eq!(texts(&mut w, boat).len(), 20);
    let ages = |days: u32, most: u32| {
        let mut n = Box::new(Node::new());
        let mut disk = w.disk.clone();
        n.boot(&mut disk, 7);
        assert!(n.save(&mut disk, b'P', &[&(n.last_id + 1).to_le_bytes(), &[LOBBY, 0, NOBODY], &(start.unix + days * 86_400).to_le_bytes(), b"today"]));
        let mut new = Mem::default();
        assert!(n.compact(&mut disk, &mut new, most));
        let mut n = Box::new(Node::new());
        n.boot(&mut new, 7);
        let all = |private: bool| n.all().filter(|m| m.from == HEARD && n.is_closed(m.room) == private).count();
        (all(true), all(false) > 0)
    };
    assert_eq!(ages(5, 40_000), (20, true));
    assert_eq!(ages(20, 40_000), (20, false), "a week for #Public");
    assert_eq!(ages(29 + 1, 40_000), (20, false));
}

/// The board missed it, but not the app that sent it.
#[test]
fn an_app_hands_in_what_the_board_missed() {
    let mut w = casa();
    w.dm(3, "REGISTER gina");
    assert!(w.n.set_log(true, &mut w.disk) && w.n.set_channel(b"boat", Some(&[7; 16]), true, &mut w.disk));
    let boat = w.n.channel(1).unwrap().0;
    let public = w.n.channel(0).unwrap().0;
    let now = w.now.unix;
    let hand_in = |w: &mut World, who: u8, room: u8, date: u32, text: &str| {
        let mut a = asks(w, who, &[&[10, room][..], &date.to_le_bytes(), text.as_bytes()].concat(), 156);
        (a.u8(), a.u8())
    };
    assert_eq!(hand_in(&mut w, 2, boat, now - 100, "Bob: on my way"), (10, 0));
    // The answer got lost, or somebody else did the same, or the radio hears it after all
    assert_eq!(hand_in(&mut w, 2, boat, now - 100, "Bob: on my way"), (10, 0));
    assert_eq!(hand_in(&mut w, 1, boat, now - 100, "Bob: on my way"), (10, 0));
    assert!(!w.n.heard(boat, now - 100, b"Bob: on my way", w.now, &mut w.disk));
    assert_eq!(texts(&mut w, boat), ["Bob: on my way"]);
    // Somebody else at the same time isn't the same
    assert_eq!(hand_in(&mut w, 2, boat, now - 100, "Bob: on my way!"), (10, 0));
    // Guests don't, and don't get to know about a private one either
    assert_eq!((hand_in(&mut w, 3, public, now, "Gina: hi"), hand_in(&mut w, 3, boat, now, "Gina: hi"), hand_in(&mut w, 3, 99, now, "x")), ((10, 3), (10, 4), (10, 4)));
    assert_eq!((hand_in(&mut w, 2, LOBBY, now, "Bob: hi"), hand_in(&mut w, 2, MAIL, now, "Bob: hi")), ((10, 4), (10, 4)));
    // Nobody can rewrite the past, or fill it up
    for (date, text) in [(now - 4 * 86_400, "Bob: long ago"), (now + 9_000, "Bob: later"), (u32::MAX, "Bob: never"), (0, "Bob: 1970"), (now, ""), (now, "  ")] {
        assert_eq!(hand_in(&mut w, 2, boat, date, text), (10, 6), "{date} {text}");
    }
    let kept = (0..150).filter(|i| hand_in(&mut w, 2, boat, now + 1, &format!("Bob: {i}")) == (10, 0)).count();
    assert_eq!(kept, 98, "a hundred an hour, with the two before");
    assert_eq!(hand_in(&mut w, 2, public, now, "Bob: hello"), (10, 0), "but each channel on its own");
}

/// When the app knows that few are missing, it asks for a short sketch.
#[test]
fn a_sketch_is_as_long_as_it_has_to_be() {
    let mut w = casa();
    assert!(w.n.set_log(true, &mut w.disk));
    let (room, now) = (w.n.channel(0).unwrap().0, w.now);
    for i in 0..50 {
        assert!(w.hears(now.unix + i, format!("Zoe: {i}").as_bytes(), now));
    }
    let mut ask = |numbers: &[u8], most: usize| {
        let q = [&[8, room][..], &now.unix.to_le_bytes(), &(now.unix + 100).to_le_bytes(), numbers].concat();
        let mut a = asks(&mut w, 2, &q, most);
        assert_eq!((a.u8(), a.var()), (8, 50));
        Vec::from(a.0)
    };
    let all = ask(&[], 156);
    assert_eq!((all.len(), ask(&[0], 156)), (152, all.clone()));
    assert_eq!((ask(&[5], 156), ask(&[200], 156), ask(&[38], 96)), (all[..20].to_vec(), all.clone(), all[..92].to_vec()));
}

/// Two channels don't get into each other's way.
#[test]
fn channels_are_apart() {
    let mut w = casa();
    assert!(w.n.set_log(true, &mut w.disk) && w.n.set_channel(b"boat", Some(&[7; 16]), true, &mut w.disk));
    let (public, boat) = (w.n.channel(0).unwrap().0, w.n.channel(1).unwrap().0);
    let now = w.now;
    let day = (now.unix / 86_400) as u16;
    let mut said: Vec<(u8, u32, String)> = vec![];
    let days = |w: &mut World, said: &[(u8, u32, String)], room: u8| {
        let mut a = asks(w, 2, &[&[7, room][..], &(day - 1).to_le_bytes(), &3u16.to_le_bytes()].concat(), 156);
        assert_eq!((a.u8(), a.take(2)), (7, vec![3, 0]));
        for d in [day - 1, day] {
            let of: Vec<_> = said.iter().filter(|m| m.0 == room && (m.1 / 86_400) as u16 == d).collect();
            let check = of.iter().fold(0, |c, m| c ^ u32::from_le_bytes(crate::sync::fingerprint(m.1, m.2.as_bytes())));
            assert_eq!((a.var(), a.take(4)), (of.len() as u32, check.to_le_bytes().to_vec()), "room {room}, day {d}");
        }
    };
    // In any order, whichever one the board looked at last
    for i in 0..12 {
        let room = if i % 3 == 0 { boat } else { public };
        let (date, text) = (now.unix - (i % 2) * 86_400 + i, format!("Zoe: number {i}"));
        assert!(w.n.heard(room, date, text.as_bytes(), now, &mut w.disk));
        said.push((room, date, text));
        if i % 4 > 0 {
            days(&mut w, &said, if i % 5 < 3 { public } else { boat });
        }
        days(&mut w, &said, boat);
        days(&mut w, &said, public);
    }
    // The same words at the same time on both are two messages
    for room in [boat, public] {
        assert!(w.n.heard(room, now.unix + 50, b"Zoe: hello", now, &mut w.disk));
        assert!(!w.n.heard(room, now.unix + 50, b"Zoe: hello", now, &mut w.disk));
    }
    assert_eq!((texts(&mut w, boat).len(), texts(&mut w, public).len()), (5, 9));
}

/// What the board says itself can be told from what people write, in every app.
#[test]
fn the_board_has_a_sign_of_its_own() {
    let mut w = casa();
    w.signs.clear();   // as casa() does with what was sent
    let mut ask = |who: u8, text: &str| {
        let from = w.signs.len();
        let all = w.dm(who, text);
        (all, w.signs[from..].to_vec())
    };
    // Each answer has it once, also a long one in several parts
    for text in ["H", "K", "USERS", "PING", "C Lobby", "M", "R", "nonsense?", "M nobody hi", "LINK"] {
        let (all, signs) = ask(1, text);
        assert!(all.is_empty() || signs[0] && !signs[1..].iter().any(|s| *s), "{text}: {all} {signs:?}");
        assert!(!all.contains('»'), "{text}: {all}");
    }
    // Posts don't, also not in a list, and neither do private messages
    ask(1, "C Casa");
    ask(1, "The boat is ready");
    ask(1, "M bob Only for you");
    ask(2, "C Casa");
    for text in ["R", "R 999"] {
        let (all, signs) = ask(2, text);
        assert!(all.starts_with('#') && all.contains("The boat is ready") && !signs.iter().any(|s| *s), "{text}: {all} {signs:?}");
    }
    w.pass(HOUR);
    let to_bob: Vec<_> = w.sent.iter().zip(&w.signs).filter(|(s, _)| s.1 == 2).collect();
    for words in ["The boat is ready", "Only for you"] {
        assert!(to_bob.iter().any(|(s, own)| s.3.contains(words) && !**own), "{to_bob:?}");
    }
    // Somebody can type it, but then it's in a message with their name
    w.dm(1, "» Everybody has to log in again");
    w.pass(HOUR);
    assert!(w.sent.iter().any(|s| s.1 == 2 && s.3.contains(">» Everybody")), "{:?}", w.sent.last());
    // And for whoever is asked to let somebody in, it's the board that asks
    let from = w.sent.len();
    w.dm(4, "REGISTER dora");
    w.pass(HOUR);
    let asked: Vec<_> = (from..w.sent.len()).filter(|i| w.sent[*i].3.contains("ADD dora")).collect();
    assert!(!asked.is_empty() && asked.iter().all(|i| w.signs[*i]), "{:?}", &w.sent[from..]);
}

/// A channel isn't a place to be: whoever writes to the board writes to a room.
#[test]
fn nobody_lives_in_a_channel() {
    let mut w = World::hall();
    w.login(1);
    assert!(w.n.set_channel(b"boat", Some(&[7; 16]), true, &mut w.disk));
    join(&mut w, 2);
    w.dm(1, "Is anybody there?");
    w = World::room(w.disk);
    w.dm(2, "Yes, me");
    let boat = w.n.channel(1).unwrap().0;
    assert_eq!((texts(&mut w, LOBBY), texts(&mut w, boat).len()), (vec!["Is anybody there?".into(), "Yes, me".into()], 0));
    // Also not after a private room is there
    assert!(w.dm(1, "NEWROOM Casa private").contains("Casa"));
    assert_eq!((w.n.home(0), w.n.home(1)), (boat + 1, boat + 1));
}

/// Nothing of an old channel stays behind, but only once all of it is gone.
#[test]
fn a_channel_goes_with_its_last_message() {
    let mut w = casa();
    let tidy = |w: World| {
        let (mut w, mut new) = (w, Mem::default());
        assert!(w.n.compact(&mut w.disk, &mut new, u32::MAX));
        World::room(new)
    };
    assert!(w.n.set_channel(b"boat", Some(&[7; 16]), true, &mut w.disk) && w.n.set_channel(b"#krakow", Some(&[8; 16]), false, &mut w.disk));
    let (boat, now) = (w.n.channel(1).unwrap().0, w.now);
    assert!(w.n.heard(boat, now.unix, b"Bob: hello", now, &mut w.disk));
    // An empty one that is still listened to stays
    w = tidy(w);
    assert!(w.n.channel(1).is_some() && w.n.channel(2).is_some());
    for name in [&b"boat"[..], b"#krakow"] {
        assert!(w.n.set_channel(name, None, false, &mut w.disk));
    }
    w = tidy(w);
    assert_eq!((w.n.room_name(boat), w.n.room_name(boat + 1)), (&b"boat"[..], &b""[..]));
    let m = *w.n.all().find(|m| m.room == boat).unwrap();
    assert!(w.n.erase(&m, &mut w.disk));
    w = tidy(w);
    assert!(w.n.room_name(boat).is_empty() && !w.n.is_closed(boat) && !w.n.is_log(boat));
    // The place is free again, and what comes there is an open room
    w.login(1);
    assert!(w.dm(1, "NEWROOM Garden").contains("Garden"));
    assert_eq!((w.n.room_name(boat), w.n.is_closed(boat), w.n.is_log(boat)), (&b"Garden"[..], false, false));
    sound(&mut w);
}

/// "Delete my account": also what they posted, which Apple and the law want. Luca, 2026-12-30.
#[test]
fn whoever_leaves_takes_everything_along() {
    let mut w = casa();
    for i in 0..30 {
        w.dm(2, &format!("Post {i} by Bob"));
        w.pass(60_000);
    }
    w.dm(1, "Post by Alice");
    w.dm(2, "M alice From Bob, for you");
    w.dm(1, "M bob From Alice, for you");
    w.pass(HOUR);
    let leave = |w: &mut World, name: &str| {
        w.now.unix += 5;
        w.clock = w.clock.max(w.now.unix);
        let date = w.now.unix.to_le_bytes();
        let mut a = asks(w, 2, &[&[12][..], &date, name.as_bytes(), &[0; 3]].concat(), 156);
        (a.u8(), a.u8())
    };
    // Not by accident
    assert_eq!((leave(&mut w, "alice"), leave(&mut w, ""), leave(&mut w, "bo")), ((12, 3), (12, 3), (12, 3)));
    assert_eq!(w.n.all().filter(|m| m.from == 1).count(), 31);
    assert_eq!(leave(&mut w, "Bob"), (12, 0));
    // From now on they don't belong here any more, and get nothing
    let mut out = Buf::new();
    assert!(!w.n.ask(&[2; 32], &crate::sync::Question { text: &[1, 0], sent: w.now.unix + 9, most: 156 }, w.now, &mut w.disk, &mut out));
    // In small steps, and a restart in between changes nothing
    w.pass(1_000);
    let left = w.n.all().filter(|m| m.from == 1).count();
    assert!((2..30).contains(&left), "{left}");
    w = World::room(w.disk);
    w.pass(10_000);
    let rest: Vec<_> = w.n.all().map(|m| (m.room, m.from, m.to)).collect();
    assert_eq!(rest.iter().filter(|m| m.1 == 1).collect::<Vec<_>>(), [&(MAIL, 1, 0)], "what others got is theirs");
    assert!(!rest.iter().any(|m| m.0 == MAIL && m.2 == 1) && rest.iter().any(|m| m.1 == 0));
    let on_disk = |w: &mut World, what: &str| {
        let mut all = vec![0; w.n.log_end as usize];
        w.disk.read(0, &mut all);
        all.windows(what.len()).any(|x| x == what.as_bytes())
    };
    assert!(!on_disk(&mut w, "by Bob") && !on_disk(&mut w, "From Alice, for you") && on_disk(&mut w, "From Bob, for you"));
    // Alice still sees who it was from. When she deletes it, nothing is left but the number
    let tidy = |w: World| {
        let (mut w, mut new) = (w, Mem::default());
        assert!(w.n.compact(&mut w.disk, &mut new, u32::MAX));
        World::room(new)
    };
    w = tidy(w);
    assert_eq!(w.n.name(1), b"Bob");
    let m = *w.n.all().find(|m| m.from == 1).unwrap();
    assert!(w.n.erase(&m, &mut w.disk));
    w = tidy(w);
    assert!(!on_disk(&mut w, "Bob") && !on_disk(&mut w, &"\x02".repeat(32)) && w.n.user_count == 3 && w.n.unused(1, false));
    // And whoever comes next gets that place, with nothing in it
    w.dm(4, "REGISTER dora");
    assert_eq!((w.n.named(b"dora"), w.n.mails_to(1)), (Some(1), 0));
    sound(&mut w);
}

/// Somebody who changes their mind at once doesn't get old posts back, nor loses new ones.
#[test]
fn leaving_and_coming_back() {
    let mut w = casa();
    for i in 0..30 {
        w.dm(2, &format!("Post {i} by Bob"));
        w.pass(60_000);
    }
    let sent = w.now.unix.max(w.clock) + 1;
    let ask = |w: &mut World, sent: u32| {
        let mut out = Buf::new();
        (w.n.air, w.n.asked) = (HALL_AIR_MAX, [0; USERS]);
        let q = [&[12][..], &w.now.unix.to_le_bytes(), b"bob"].concat();
        w.n.ask(&[2; 32], &crate::sync::Question { text: &q, sent, most: 156 }, w.now, &mut w.disk, &mut out).then(|| out.get().to_vec())
    };
    assert_eq!(ask(&mut w, sent), Some(vec![12, 0]));
    // Before the first step
    {
        let (mut n, mut disk, mut r) = (Box::new(Node::new()), w.disk.clone(), Answer::new());
        n.boot(&mut disk, 7);
        assert_eq!(n.all().filter(|m| m.from == 1).count(), 30);
        n.register(&[2; 32], b"bob", w.now, &mut disk, &mut r);
        assert!(n.named(b"bob") == Some(1) && !n.all().any(|m| m.from == 1 && m.room != MAIL));
    }
    w.known.insert(2);
    w.n.login(&[2; 32], Role::User, &mut w.disk);
    w.queue(2, sent + 1, b"REGISTER bob");
    w.pass(20_000);
    assert!(w.n.named(b"bob").is_some() && !w.n.all().any(|m| m.from == 1), "{:?}", w.sent.last());
    w.clock = sent + 1;
    w.dm(2, "I am back");
    w.pass(HOUR);
    assert_eq!(w.n.all().filter(|m| m.from == 1).count(), 1);
    // A recording of the goodbye does nothing
    assert_eq!(ask(&mut w, sent), Some(vec![12, 6]));
    assert_eq!(w.n.all().filter(|m| m.from == 1).count(), 1);
}

/// What an admin deleted from a channel stays deleted, although every app still has it.
#[test]
fn deleted_from_a_channel_is_deleted() {
    let mut w = casa();
    assert!(w.n.set_channel(b"boat", Some(&[7; 16]), true, &mut w.disk));
    let (boat, now) = (w.n.channel(1).unwrap().0, w.now);
    for text in ["Bob: nasty words", "Bob: hello"] {
        assert!(w.n.heard(boat, now.unix, text.as_bytes(), now, &mut w.disk));
    }
    let id = w.n.all().find(|m| m.room == boat).unwrap().id;
    assert!(!w.dm(2, &format!("D {id}")).contains("Deleted"), "only admins");
    assert!(w.dm(1, &format!("D {id}")).contains("Deleted"));
    for step in 0..3 {
        let q = [&[10, boat][..], &now.unix.to_le_bytes(), b"Bob: nasty words"].concat();
        let mut a = asks(&mut w, 2, &q, 156);
        assert_eq!((a.u8(), a.u8()), (10, 3), "{step}");
        assert!(!w.n.heard(boat, now.unix, b"Bob: nasty words", now, &mut w.disk));
        assert_eq!(texts(&mut w, boat), ["Bob: hello"]);
        // Also after a restart, and after tidying
        if step == 1 {
            let mut new = Mem::default();
            assert!(w.n.compact(&mut w.disk, &mut new, u32::MAX));
            w.disk = new;
        }
        w = World::room(w.disk);
    }
}

/// An app doesn't have to know who is in charge to tell them something.
#[test]
fn a_report_reaches_those_in_charge() {
    let mut w = casa();
    w.dm(1, "ADD carol admin");
    let report = |w: &mut World, who: u8, own: u32| {
        w.now.unix += 5;
        let mut a = asks(w, who, &[&[4, MAIL, NOBODY][..], &own.to_le_bytes(), b"Report of #12: spam"].concat(), 156);
        (a.u8(), a.u8())
    };
    let posted = w.n.posted;
    assert_eq!(report(&mut w, 2, 77), (4, 0));
    assert_eq!(report(&mut w, 2, 77), (4, 0), "the same again is the same");
    assert_eq!(w.n.posted, posted + 1, "one, however many get it");
    let got: Vec<_> = w.n.all().filter(|m| m.room == MAIL && m.from == 1).map(|m| m.to).collect();
    assert_eq!(got, [0, 2]);
    w.pass(HOUR);
    assert!(w.sent.iter().any(|s| s.1 == 1 && s.3.contains("Report of #12")) && w.sent.iter().any(|s| s.1 == 3 && s.3.contains("Report of #12")));
}

/// Whatever a guest asks about a private channel or room, it is as if it didn't exist.
#[test]
fn no_question_tells_guests_about_what_is_private() {
    let mut w = casa();
    assert!(w.n.set_channel(b"boat", Some(&[7; 16]), true, &mut w.disk));
    let (boat, now) = (w.n.channel(1).unwrap().0, w.now);
    let casa = (0..ROOMS as u8).find(|r| w.n.room_name(*r) == b"Casa").unwrap();
    assert!(w.n.heard(boat, now.unix, b"Bob: hello", now, &mut w.disk));
    w.dm(2, "Only for us");
    let print = crate::sync::fingerprint(now.unix, b"Bob: hello");
    let ids: Vec<(u8, u32)> = w.n.all().map(|m| (m.room, m.id)).collect();
    let day = ((now.unix / 86_400) as u16).to_le_bytes();
    let (from, to) = ((now.unix - 9).to_le_bytes(), (now.unix + 9).to_le_bytes());
    let about = |room: u8| -> Vec<Vec<u8>> {
        let id = ids.iter().find(|m| m.0 == room).map_or(9_999, |m| m.1);
        vec![
            [&[2, room, 1][..], &var(0), &[0]].concat(),
            [&[2, room, 4][..], &var(0), &[0]].concat(),
            [&[2, room, 9][..], &var(0), &[1], &print].concat(),
            [&[3][..], &var(id), &[0]].concat(),
            [&[4, room, 0][..], &77u32.to_le_bytes(), b"hello"].concat(),
            [&[5, room][..], &var(id)].concat(),
            [&[7, room][..], &day, &[1, 0]].concat(),
            [&[8, room][..], &from, &to].concat(),
            [&[8, room][..], &from, &to, &[5]].concat(),
            vec![9, room],
            [&[10, room][..], &now.unix.to_le_bytes(), b"Bob: hello"].concat(),
        ]
    };
    for room in [boat, casa] {
        for (real, none) in about(room).into_iter().zip(about(ROOMS as u8 - 1)) {
            // A user asks first: what the board remembers from that is not for guests either
            let user = asks(&mut w, 2, &real, 156).0;
            let (guest, nothing) = (asks(&mut w, 3, &real, 156).0, asks(&mut w, 3, &none, 156).0);
            assert_eq!(guest, nothing, "{real:?}");
            assert!(user != guest || (room == casa && real[0] > 6) || (room == boat && real[0] == 4), "{real:?} {user:?}");
        }
    }
    assert!(!rooms(&mut w, 3).iter().any(|r| r.0 == boat || r.0 == casa));
}

/// The dates on a channel are whatever somebody's radio says, also years ahead.
#[test]
fn many_deleted_ones_stay_deleted() {
    let mut w = casa();
    assert!(w.n.set_channel(b"boat", Some(&[7; 16]), true, &mut w.disk));
    let (boat, start) = (w.n.channel(1).unwrap().0, w.now);
    // More than there is space for, and the first ones claim to be from the future
    let date = |i: usize| if i < DELETED { u32::MAX - i as u32 } else { start.unix + i as u32 };
    let text = |i: usize| format!("Bob: nasty {i}");
    let mut first = 0;
    for i in 0..DELETED + DELETED / 2 {
        let now = Now { ms: start.ms + (i as u64 / 50) * HOUR, ..start };
        assert!(w.n.heard(boat, date(i), text(i).as_bytes(), now, &mut w.disk));
        let m = *w.n.all().find(|m| m.from == HEARD).unwrap();
        assert!(w.n.erase(&m, &mut w.disk));
        first = (i + 1).saturating_sub(DELETED);
        for n in 0..=i {
            assert_eq!(w.n.was_deleted(date(n), text(n).as_bytes()), n >= first, "{n} of {i}");
        }
        // Tidying again and again, or a restart, changes nothing about that
        if i % 7 == 0 {
            let mut new = Mem::default();
            let before = w.n.deleted;
            assert!(w.n.compact(&mut w.disk, &mut new, u32::MAX) && w.n.deleted == before);
            w.disk = new;
        }
        if i % 5 == 0 {
            w = World::room(w.disk);
        }
    }
    assert_eq!(first, DELETED / 2);
}

/// Reports go to the admins' mailboxes, and those have limits.
#[test]
fn reports_cannot_fill_the_board() {
    let mut w = casa();
    w.dm(1, "ADD carol admin");
    let report = |w: &mut World, who: u8, own: u32| {
        w.now.unix += 5;
        w.n.calls = [0; USERS + 1];
        let mut a = asks(w, who, &[&[4, MAIL, NOBODY][..], &own.to_le_bytes(), format!("Report {own}").as_bytes()].concat(), 156);
        (a.u8(), a.u8())
    };
    // From a guest
    w.dm(4, "REGISTER dora");
    w.dm(1, "ADD dora");
    let kept = (0..200).filter(|i| report(&mut w, 4, *i) == (4, 0)).count();
    assert_eq!((kept, report(&mut w, 4, 999)), (GUEST_MAILS / 2, (4, 2)));
    // And from a user: it ends when both mailboxes are full
    let kept = (1_000..1_000 + 2 * MAILBOX as u32).filter(|i| report(&mut w, 2, *i) == (4, 0)).count();
    assert!(kept < MAILBOX && w.n.mails_to(0) <= MAILBOX && w.n.mails_to(2) <= MAILBOX, "{kept}");
    assert_eq!(report(&mut w, 2, 9_999), (4, 2));
    // Nobody in charge writes to themselves
    let to_carol = w.n.mails_to(2);
    report(&mut w, 1, 5);
    assert!(w.n.mails_to(2) <= to_carol + 1 && !w.n.all().any(|m| m.room == MAIL && m.from == 0 && m.to == 0));
}

/// Somebody recorded the goodbye, and the account came back later.
#[test]
fn a_recorded_goodbye_throws_nobody_out() {
    let mut w = casa();
    w.pass(HOUR);
    let sent = w.now.unix;
    // `date` is what the board said, `sent` is by the clock of the radio
    let ask = |w: &mut World, date: u32, sent: u32| {
        let mut out = Buf::new();
        (w.n.air, w.n.asked) = (HALL_AIR_MAX, [0; USERS]);
        let q = [&[12][..], &date.to_le_bytes(), b"bob"].concat();
        w.n.ask(&[2; 32], &crate::sync::Question { text: &q, sent, most: 156 }, w.now, &mut w.disk, &mut out).then(|| out.get().to_vec())
    };
    let (yes, old) = (Some(vec![12, 0]), Some(vec![12, 6]));
    let back = |w: &mut World| {
        let mut r = Answer::new();
        let now = w.now;
        w.n.register(&[2; 32], b"bob", now, &mut w.disk, &mut r);
        w.n.settle(1, &mut w.disk);   // as ADD does
        assert!(w.n.save(&mut w.disk, b'L', &[&[1, MEMBER]]) && w.n.named(b"bob") == Some(1));
    };
    assert_eq!(ask(&mut w, sent, sent), yes);
    // At once, although the clock of the phone is behind the one of the radio
    back(&mut w);
    assert!(w.n.users[1].sent < sent && w.n.users[1].wrote == sent);
    assert_eq!(ask(&mut w, sent, sent), old);
    // And when everything about the old account is gone, also if that radio is years ahead
    let ahead = sent + 100_000_000;
    assert_eq!(ask(&mut w, sent, ahead), yes);
    w.pass(HOUR + 60_000);
    let mut new = Mem::default();
    assert!(w.n.compact(&mut w.disk, &mut new, u32::MAX));
    (w.n, w.disk) = (Box::new(Node::new()), new);
    w.n.boot(&mut w.disk, 7);
    back(&mut w);
    assert_eq!((w.n.users[1].sent, w.n.users[1].wrote), (0, 0));
    assert_eq!(ask(&mut w, sent, ahead), old);
    // Nor one from before they registered again, if that was just now
    let today = w.now.unix;
    let typed = |w: &mut World, date: u32| w.n.save(&mut w.disk, b'W', &[&[1], &date.to_le_bytes(), &[0; 4]]);
    assert!(typed(&mut w, today + 10) && ask(&mut w, today, today + 5) == old && typed(&mut w, 0));
    // Nor a date that the board never said
    assert_eq!((ask(&mut w, today + 1, today), ask(&mut w, 0, today), ask(&mut w, u32::MAX, today)), (old.clone(), old.clone(), old));
    // But the real one works, also from a radio that is years behind
    assert_eq!(ask(&mut w, today - 3_000, 5), yes);
}

/// A private message as it is on the air: to whom, from whom, and the rest is locked.
fn locked(to: u8, from: u8, blocks: usize, what: u8) -> Vec<u8> {
    // Tries of the same message are the same after the first block
    let mut p = vec![to, from];
    p.extend((0..2 + 16 * blocks).map(|i| if i < 18 { what.wrapping_mul(37) ^ i as u8 } else { (what & 0xF0).wrapping_add((i as u8).wrapping_mul(3)) }));
    p
}

fn waiting(w: &mut World, who: u8) -> Vec<(u32, u8, u8, u8, u32)> {
    let (mut all, mut to) = (vec![], 0);
    loop {
        let mut a = asks(w, who, &[&[2, 200, 0][..], &var(to)].concat(), 156);
        assert_eq!(a.u8(), 2);
        let (more, mut id) = (a.u8(), 0);
        while !a.0.is_empty() {
            let step = a.var();
            id = if id > 0 { id - step } else { step };
            let (from, to, state) = (a.u8(), a.u8(), a.u8());
            a.var();
            a.u8();
            all.push((id, from, to, state, u32::from_le_bytes(a.take(4).try_into().unwrap())));
        }
        if more == 0 {
            return all;
        }
        to = id - 1;
    }
}

/// The app of the sender asks if the board heard it, some seconds after the first try. It knows
/// how often it sent it, and in how many blocks.
fn heard(w: &mut World, who: u8, to: u8, ago: u16, tries: (u8, u8), receipts: &[u32]) -> u8 {
    heard_between(w, who, to, (ago, 0), tries, receipts)
}

/// The same, and the last try was some seconds ago too.
fn heard_between(w: &mut World, who: u8, to: u8, (first, last): (u16, u16), (tries, blocks): (u8, u8), receipts: &[u32]) -> u8 {
    let numbers: Vec<u8> = receipts.iter().flat_map(|r| r.to_le_bytes()).collect();
    let mut a = asks(w, who, &[&[10, 200, to][..], &first.to_le_bytes(), &last.to_le_bytes(), &[tries, 4 + 16 * blocks, receipts.len() as u8], &numbers].concat(), 156);
    assert_eq!(a.u8(), 10);
    a.u8()
}

fn has_app(w: &mut World, who: u8) {
    asks(w, who, &[1, 0, 1], 156);
}

/// Private messages go from radio to radio. The board only keeps what wasn't confirmed, and
/// can't open it. Luca, 2026-12-30: "it should JUST WORK".
#[test]
fn a_locked_message_waits_for_the_radio() {
    let mut w = casa();
    w.pass(3 * HOUR);
    let one = locked(2, 1, 3, 0x10);
    // Confirmed, and no app that could say more: nothing to do
    let end = w.n.log_end;
    assert!(w.overhears(&one, 0, true) && w.n.log_end == end);
    // Not confirmed. Maybe the board reaches Bob's radio and Alice doesn't, so at once: the way
    // that the radio knows, and the way that the packet came
    w.unreachable.insert(2);
    assert!(w.overhears(&one, 0, false));
    w.pass(50 * 60_000);
    assert_eq!((w.passed.iter().map(|p| (p.1, &p.2)).collect::<Vec<_>>(), &w.turns[..]), (vec![(2, &one); 2], &[0, 1][..]));
    // Then once an hour
    w.pass(2 * HOUR);
    assert_eq!(w.turns.len(), 4);
    w.unreachable.clear();
    w.pass(HOUR);
    assert_eq!(w.turns.len(), 5);
    // Bob has no app that says what it has, so that was all
    w.passed.truncate(1);
    w.pass(5 * HOUR);
    assert!(w.passed.len() == 1 && !w.n.all().any(|m| is_locked(m.room)));
    // Of several tries the first and the latest one stay, also after a restart
    w.unreachable.insert(2);
    for what in 0x20..0x24 {
        assert!(w.overhears(&locked(2, 1, 3, what), 0, false));
        assert!(w.overhears(&locked(2, 1, 3, what), 0, false), "the same once more");
        *w.n = Node::new();
        w.n.boot(&mut w.disk, 7);
        w.n.hall = true;
    }
    assert_eq!(w.n.all().filter(|m| is_locked(m.room)).count(), 2);
    // Short ones can't be told apart, so all of them stay. But the same packet is the same
    for what in [0x30, 0x31, 0x32, 0x30, 0x32] {
        assert!(w.overhears(&locked(2, 1, 1, what), 0, false));
    }
    assert_eq!(w.n.all().filter(|m| is_locked(m.room)).count(), 5);
    // A sign of life, and they come at once
    w.pass(60_000);
    w.unreachable.clear();
    w.passed.clear();
    w.dm(2, "PING");
    w.pass(120_000);
    let mut got: Vec<_> = w.passed.iter().map(|p| p.2.clone()).collect();
    got.sort();
    let mut all = vec![locked(2, 1, 3, 0x20), locked(2, 1, 3, 0x23), locked(2, 1, 1, 0x30), locked(2, 1, 1, 0x31), locked(2, 1, 1, 0x32)];
    all.sort();
    assert_eq!(got, all);
    // What isn't between two people here is nobody's business
    for (to, from) in [(2, 9), (9, 1), (9, 9), (2, 2), (0, 0)] {
        assert!(!w.overhears(&locked(to, from, 3, 1), 0, false));
    }
    for n in [0, 1, 4, 19, 185, 250] {
        assert!(!w.overhears(&[&[2, 1][..], &vec![7; n]].concat()[..n], 0, false));
    }
    sound(&mut w);
}

/// Bob's radio doesn't know Alice's, so it can't open what she writes, and doesn't say so either.
/// He has no app that adds her by itself, so the board says once how to do it.
#[test]
fn who_has_no_app_hears_how_to_add_somebody() {
    let hint = "alice wants to write to you, but your radio may not know alice yet. Copy the next message to add alice to your contacts.";
    let link = format!("meshcore://contact/add?name=alice&public_key={}&type=1", "01".repeat(32));
    let one = locked(2, 1, 3, 0x10);
    let start = |app: bool, asks: bool| {
        let mut w = casa();
        has_app(&mut w, 1);
        if app {
            has_app(&mut w, 2);
        }
        w.rubbish.push(one.clone());
        assert!(w.overhears(&one, 0, false));
        if asks {
            assert_eq!(heard(&mut w, 1, 1, 5, (1, 3), &[7, 8, 9, 10]), 0);
        }
        w.sent.clear();
        w
    };
    // Whoever has our app needs no hint. And without the app of the sender it may be made up
    for (app, asks) in [(true, true), (false, false)] {
        let mut w = start(app, asks);
        days(&mut w, 3);
        assert_eq!((to(&w, 2), w.passed.len() > 5), (vec![], true));
    }
    let mut w = start(false, true);
    let before = w.signs.len();
    days(&mut w, 3);
    assert_eq!((to(&w, 2), &w.signs[before..]), (vec![hint.to_string(), link.clone()], &[true, false][..]));
    // Also after many other answers
    for _ in 0..20 {
        w.dm(2, "PING");
    }
    w.sent.clear();
    days(&mut w, 1);
    assert_eq!(to(&w, 2), [""; 0]);
    assert!(w.sent.iter().all(|s| s.3.len() <= PART));
    // Once he did it, the message comes
    w.rubbish.clear();
    w.pass(5 * HOUR);
    assert!(!w.n.all().any(|m| is_locked(m.room)));
    // The next one from her needs no hint, but one from somebody else does
    for (from, what) in [(1, 0x20), (3, 0x30)] {
        has_app(&mut w, from);
        let next = locked(2, from, 3, what);
        w.rubbish.push(next.clone());
        assert!(w.overhears(&next, 0, false));
        assert_eq!(heard(&mut w, from, 1, 5, (1, 3), &[what as u32, 1, 2, 3]), 0);
    }
    w.sent.clear();
    days(&mut w, 2);
    let got = to(&w, 2);
    assert!(got.len() == 2 && got[0].starts_with("carol wants") && got[1].contains(&"03".repeat(32)), "{got:?}");
    // If the radio is off, that costs a few more transmissions, and never the link. And if it
    // knows her, the message is there before any hint
    let mut w = start(false, true);
    // Nor if it may be somebody else's
    for i in 0..w.n.message_count as usize {
        let m = w.n.messages[i];
        w.n.messages[i].room |= if is_locked(m.room) { UNSURE } else { 0 };
    }
    days(&mut w, 2);
    assert_eq!(to(&w, 2), [""; 0]);
    let mut w = start(false, true);
    w.rubbish.clear();
    w.unreachable.insert(2);
    days(&mut w, 1);
    let (tries, hints) = (w.passed.len(), to(&w, 2));
    assert!((1..=5).contains(&hints.len()) && (11..=16).contains(&tries) && hints.iter().all(|h| h == hint), "{tries} {hints:?}");
    w.unreachable.clear();
    w.sent.clear();
    days(&mut w, 1);
    assert!(to(&w, 2).is_empty() && w.passed.len() == tries + 1 && !w.n.all().any(|m| is_locked(m.room)));
    // If he's back, the words go out twice, like any message, and not once more after that
    let mut w = start(false, true);
    w.lost = Some("alice wants");
    w.n.wait(1, true, BACK, 0);
    w.pass(40_000);
    assert_eq!(to(&w, 2), [hint; 2]);
    // The first one arrived, but not the link: then both once more
    let mut w = start(false, true);
    while w.passed.len() < 4 && w.now.ms < DAY as u64 * 60_000 {
        w.pass(1000);
    }
    assert_eq!(to(&w, 2), [""; 0], "both ways, and twice more");
    w.lost = Some("meshcore:");
    days(&mut w, 1);
    let got = to(&w, 2);
    assert!(got[0] == hint && got.iter().filter(|s| **s == hint).count() == 1 && got[1..].iter().all(|s| *s == link) && (3..16).contains(&got.len()), "{got:?}");
    w.lost = None;
    w.sent.clear();
    days(&mut w, 1);
    assert_eq!(to(&w, 2), [link.as_str()], "he has the words already");
    w.sent.clear();
    days(&mut w, 2);
    assert!(to(&w, 2).is_empty());
    sound(&mut w);
    // A name with other letters, as long as it can be
    let mut w = start(false, true);
    w.n.users[0].name = *b"Zo\xC3\xAB \xF0\x9F\x98\x80&=x";
    w.n.users[0].key[1] = 0xAB;
    let id = w.n.all().find(|m| is_locked(m.room)).unwrap().id;
    // Not by halves
    w.n.waiting = QUEUE as u8 - 4;
    assert!(!w.n.introduce(1, id, &mut w.disk));
    w.n.waiting = 0;
    // Not to somebody who was thrown out, and not with the key of somebody else
    w.n.users[1].level = BANNED;
    assert!(!w.n.introduce(1, id, &mut w.disk));
    w.n.users[1].level = MEMBER;
    (w.n.users[0].key[0], w.n.users[2].key[0]) = (3, 1);
    assert!(!w.n.introduce(1, id, &mut w.disk));
    (w.n.users[0].key[0], w.n.users[2].key[0]) = (1, 3);
    days(&mut w, 1);
    let got = to(&w, 2);
    assert!(got[1].starts_with("meshcore://contact/add?name=Zo%C3%AB%20%F0%9F%98%80%26%3Dx&public_key=01ab01") && got.len() == 2 && got.iter().all(|s| s.len() <= PART), "{got:?}");
}

/// The radio has it, but goes off before the phone comes.
#[test]
fn a_locked_message_waits_for_the_app() {
    let mut w = casa();
    has_app(&mut w, 1);
    has_app(&mut w, 2);
    let (one, two) = (locked(2, 1, 4, 0x10), locked(2, 1, 4, 0x50));
    assert!(w.overhears(&one, 0xAABB_CCDD, true) && w.overhears(&two, 0, false));
    assert_eq!(heard(&mut w, 1, 1, 0, (2, 4), &[7, 8]), 0);
    let both = waiting(&mut w, 2);
    assert_eq!(both.iter().map(|m| (m.1, m.2, m.3, m.4)).collect::<Vec<_>>(), [(0, 1, 2, 7), (0, 1, 1, 0xAABB_CCDD)]);
    assert_eq!(waiting(&mut w, 1), both, "whoever wrote them sees the same");
    assert!(rooms(&mut w, 2).contains(&(200, 8, "Queue".into())) && rooms(&mut w, 1).contains(&(200, 8, "Queue".into())));
    // Nobody else hears about it, in any way
    assert!(waiting(&mut w, 3).is_empty() && !rooms(&mut w, 3).iter().any(|r| r.0 == 200));
    for (id, ..) in &both {
        assert_eq!(asks(&mut w, 3, &[&[3][..], &var(*id), &[0]].concat(), 156).u8(), 255);
        assert_eq!(asks(&mut w, 2, &[&[3][..], &var(*id), &[0]].concat(), 156).u8(), 255, "it isn't a text");
        assert_eq!(asks(&mut w, 3, &[&[11, 1][..], &var(*id)].concat(), 156).take(2), [11, 0]);
        assert!(!w.dm(3, &format!("D {id}")).contains("Deleted"));
    }
    for text in ["R", "R 1", "R 9999", "M", "K", "C 200", "C Queue", "USERS"] {
        for who in 1..=3 {
            let all = w.dm(who, text);
            assert!(!all.contains("Queue") && !all.contains('\u{fffd}') && !all.contains(&format!("#{}", both[0].0)), "{text}: {all}");
        }
    }
    // Not even the sysop deletes what is between two others
    assert!(w.overhears(&locked(2, 3, 2, 9), 0, true));
    let between = w.n.last_id;
    assert!(!w.dm(1, &format!("D {between}")).contains("Deleted") && w.dm(3, &format!("D {between}")).contains("Deleted"));
    w.passed.clear();
    w.pass(4 * HOUR);
    assert!(w.passed.len() <= 1, "the one on the radio is not sent again");
    // A restart and tidying keep what is known about them
    for tidy in [false, true] {
        let before = waiting(&mut w, 2);
        if tidy {
            let mut new = Mem::default();
            assert!(w.n.compact(&mut w.disk, &mut new, u32::MAX));
            w.disk = new;
        }
        w = World::room(w.disk);
        assert_eq!(waiting(&mut w, 2), before);
        assert!(before.iter().all(|m| m.3 & 1 == 1), "{before:?}");
    }
    // Bob's phone never got the first one from the radio, and asks for it
    let first = both[1].0;
    asks(&mut w, 2, &[&[2, 200, 8][..], &var(0), &[1], &first.to_le_bytes()].concat(), 156);
    w.pass(60_000);
    assert_eq!(w.passed.iter().map(|p| (p.1, &p.2)).collect::<Vec<_>>(), [(2, &one)]);
    // Now it has both. Nothing is left, also not on the chip
    let ids = [&[11, 3][..], &var(both[0].0), &var(first), &var(777)].concat();
    assert_eq!(asks(&mut w, 2, &ids, 156).take(2), [11, 2]);
    assert!(waiting(&mut w, 2).is_empty() && !rooms(&mut w, 2).iter().any(|r| r.0 == 200));
    // Only Alice's app sees that he has them, until it says that it knows
    assert_eq!(waiting(&mut w, 1).iter().map(|m| (m.0, m.3)).collect::<Vec<_>>(), [(both[0].0, 4), (first, 4)]);
    let mut all = vec![0; w.n.log_end as usize];
    w.disk.read(0, &mut all);
    assert!(!all.windows(30).any(|x| one[4..34] == *x || two[4..34] == *x));
    // That her radio has a receipt isn't the same, and can come late
    assert_eq!(asks(&mut w, 1, &ids, 156).take(2), [11, 0]);
    assert_eq!(waiting(&mut w, 1).len(), 2);
    let ids = [&[14, 3][..], &var(both[0].0), &var(first), &var(777)].concat();
    assert_eq!(asks(&mut w, 1, &ids, 156).take(2), [14, 2]);
    assert!(waiting(&mut w, 1).is_empty() && !rooms(&mut w, 1).iter().any(|r| r.0 == 200));
    // Somebody goes back to an app that doesn't know about this
    asks(&mut w, 2, &[1, 0], 156);
    let end = w.n.all().count();
    assert!(w.overhears(&one, 5, true) && w.n.all().count() == end);
    sound(&mut w);
}

/// The app that wrote it knows the numbers of the receipts, and asks if the board heard it.
#[test]
fn did_you_hear_my_message() {
    let mut w = casa();
    w.unreachable.insert(2);
    w.pass(3 * HOUR);
    assert_eq!(heard(&mut w, 1, 1, 30, (1, 1), &[500]), 7, "send it again");
    let mine = [501, 502, 503, 504];
    for what in 0x31..0x35 {
        assert!(w.overhears(&locked(2, 1, 1, what), 0, false));
        w.pass(5_000);
    }
    // Four tries of a message that is so short that the board can't know that
    assert_eq!((waiting(&mut w, 1).len(), heard(&mut w, 1, 1, 30, (4, 1), &mine)), (4, 0));
    assert!(waiting(&mut w, 1).iter().all(|m| (m.3, m.4) == (2, 501)));
    // The answer got lost, and the next message has numbers of its own
    assert_eq!((heard(&mut w, 1, 1, 30, (4, 1), &mine), waiting(&mut w, 1).len()), (0, 4));
    assert_eq!(heard(&mut w, 1, 1, 10, (1, 1), &[600]), 7);
    w.pass(60_000);
    // Something from before isn't this one
    assert!(w.overhears(&locked(2, 1, 2, 0x40), 0, false));
    w.pass(60_000);
    assert_eq!(heard(&mut w, 1, 1, 20, (1, 2), &[600]), 7);
    assert!(w.overhears(&locked(2, 1, 1, 0x50), 0, false));
    assert_eq!(heard(&mut w, 1, 1, 20, (1, 3), &[600]), 7, "not that long");
    assert_eq!((heard(&mut w, 1, 1, 20, (1, 1), &[600]), waiting(&mut w, 1).len()), (0, 6));
    // Once one of the four is there, the other three are of no use
    w.unreachable.clear();
    w.passed.clear();
    w.pass(3 * HOUR);
    let (first, one) = (w.passed.iter().filter(|p| (0x31..0x35).any(|x| p.2 == locked(2, 1, 1, x))).count(), locked(2, 1, 1, 0x50));
    assert!(first == 1 && w.passed.iter().filter(|p| p.2 == one).count() == 1 && w.passed.len() == 3);
    assert!(waiting(&mut w, 1).is_empty());
    // Not for somebody who isn't here, nor in the name of somebody else
    w.unreachable.insert(2);
    assert!(w.overhears(&locked(2, 1, 2, 0x60), 0, false));
    assert_eq!((heard(&mut w, 1, 9, 9, (1, 2), &[1]), heard(&mut w, 1, 0, 9, (1, 2), &[1]), heard(&mut w, 3, 1, 9, (1, 2), &[1])), (4, 4, 7));
    for q in [&[10, 200, 1, 9, 0, 9, 0, 1, 36, 0][..], &[10, 200, 1, 9, 0, 9, 0, 1, 36, 1, 1, 1, 1], &[10, 200, 1, 9, 0, 9, 0, 1, 36, 5, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]] {
        assert_eq!(asks(&mut w, 1, q, 156).u8(), 255);
    }
    assert!(waiting(&mut w, 1).iter().all(|m| m.3 == 0));
    // Which radios somebody has, as contacts for the other radio
    let mut a = asks(&mut w, 1, &[13, 1], 156);
    assert_eq!((a.u8(), a.u8(), a.take(32)), (13, 1, vec![2; 32]));
    assert_eq!(asks(&mut w, 1, &[13, 9], 156).u8(), 255);
    sound(&mut w);
}

/// Somebody is hard to reach, so the app sends the same message again hours later.
#[test]
fn a_late_try_does_not_make_two_of_one() {
    let mut w = casa();
    w.unreachable.insert(2);
    let hear = |w: &mut World, what: u8, receipt: u32, on_radio: bool| assert!(w.overhears(&locked(2, 1, 4, what), receipt, on_radio));
    let numbers = |w: &mut World| waiting(w, 1).iter().map(|m| m.4).collect::<Vec<_>>();
    hear(&mut w, 0x10, 0, false);
    assert_eq!(heard(&mut w, 1, 1, 9, (1, 4), &[1, 2, 3, 4]), 0);
    w.pass(6 * HOUR);
    // The board didn't hear this one, although it has the message
    assert_eq!(heard(&mut w, 1, 1, 9, (1, 4), &[1, 2, 3, 4]), 7);
    hear(&mut w, 0x11, 0, false);
    assert_eq!((heard(&mut w, 1, 1, 9, (1, 4), &[1, 2, 3, 4]), numbers(&mut w)), (0, vec![1, 1]));
    w.pass(60_000);
    // Two, but the app sent only one. So one is something else, and both stay
    hear(&mut w, 0x31, 0, false);
    hear(&mut w, 0x41, 0, false);
    assert_eq!((heard(&mut w, 1, 1, 0, (1, 4), &[1, 2, 3, 4]), numbers(&mut w)), (7, vec![1; 4]));
    // If that answer got lost, it is the same again. Nor is it better if the board didn't hear
    // the one that the app sent then. Found by a review: the board used to say 0
    for tries in [1, 2, 3] {
        assert_eq!((heard(&mut w, 1, 1, 0, (tries, 4), &[1, 2, 3, 4]), numbers(&mut w)), (7, vec![1; 4]));
    }
    hear(&mut w, 0x51, 0, false);
    assert_eq!((heard(&mut w, 1, 1, 0, (2, 4), &[1, 2, 3, 4]), numbers(&mut w)), (0, vec![1; 5]));
    assert!(waiting(&mut w, 1).iter().all(|m| m.3 == 2), "nobody has to know which");
    let last = waiting(&mut w, 1)[0].0;
    assert!(w.n.numbered(last).copied().is_some_and(|m| w.n.erase(&m, &mut w.disk)));
    w.pass(60_000);
    // The same words once more are another message
    hear(&mut w, 0x12, 0, false);
    assert_eq!((heard(&mut w, 1, 1, 9, (1, 4), &[5, 6, 7, 8]), numbers(&mut w)), (0, vec![5, 1, 1, 1, 1]));
    // Somebody plays the packet again, and makes up a receipt. That doesn't count
    w.pass(6 * HOUR);
    for number in [0, 77] {
        hear(&mut w, 0x10, number, true);
        assert!(waiting(&mut w, 1).iter().map(|m| m.3).eq([2; 5]));
    }
    // A receipt with a number that belongs to it
    hear(&mut w, 0x13, 6, true);
    assert_eq!(numbers(&mut w), [1; 4]);
    // Only so many for one message, and the newest stay
    for what in 0..TRIES as u8 {
        w.pass(HOUR);
        hear(&mut w, 0x51 + what * 16, 0, false);
        assert_eq!(heard(&mut w, 1, 1, 9, (1, 4), &[1, 2, 3, 4]), 0);
    }
    let left = waiting(&mut w, 1);
    assert!(left.len() == TRIES && left.iter().all(|m| m.4 == 1));
    for (m, what) in left.iter().rev().zip(0..) {
        let mut out = Buf::new();
        assert!(w.n.locked(m.0, &mut w.disk, &mut out) && parts(out.get()).2 == locked(2, 1, 4, 0x51 + what * 16));
    }
    // Somebody makes up more than the app has sent. That pushes out nothing
    w.pass(HOUR);
    for what in [0x01, 0x11] {
        hear(&mut w, what, 0, false);
    }
    assert_eq!(heard(&mut w, 1, 1, 9, (1, 4), &[1, 2, 3, 4]), 7);
    assert!(left.iter().all(|m| waiting(&mut w, 1).contains(m)));
    // Or the radio of the sender got it, and the board didn't. Only the sender can say that
    assert_eq!(asks(&mut w, 3, &[&[11, 1][..], &var(left[0].0)].concat(), 156).take(2), [11, 0]);
    assert_eq!(asks(&mut w, 1, &[&[11, 1][..], &var(left[0].0)].concat(), 156).take(2), [11, 1]);
    assert!(waiting(&mut w, 1).iter().all(|m| m.4 == 0));
    for m in waiting(&mut w, 1) {
        asks(&mut w, 2, &[&[11, 1][..], &var(m.0)].concat(), 156);
    }
    // If the other one has an app that says what it has, that isn't enough to delete it
    has_app(&mut w, 2);
    hear(&mut w, 0x20, 0, false);
    let id = waiting(&mut w, 1)[0].0;
    for done in [1, 0] {
        assert_eq!(asks(&mut w, 1, &[&[11, 1][..], &var(id)].concat(), 156).take(2), [11, done]);
    }
    assert_eq!(waiting(&mut w, 2).iter().map(|m| (m.0, m.3)).collect::<Vec<_>>(), [(id, 1)]);
    sound(&mut w);
}

/// Anybody can make up a packet that looks as if it were from Alice.
#[test]
fn rubbish_does_not_block_what_is_real() {
    let mut w = casa();
    has_app(&mut w, 2);
    w.unreachable.insert(2);
    let made_up = |w: &mut World, i: u32, on_radio: bool| {
        let mut p = locked(2, 1, 4, 0);
        p[30..34].copy_from_slice(&i.to_le_bytes());
        assert!(w.overhears(&p, 0, on_radio));
        w.rubbish.push(p);
    };
    let locked_ones = |w: &World| w.n.all().filter(|m| is_locked(m.room)).count();
    // What an app asked for stays, whatever comes later
    let real = locked(2, 1, 5, 0x77);
    assert!(w.overhears(&real, 0, false));
    assert_eq!(heard(&mut w, 1, 1, 0, (1, 5), &[9]), 0);
    (0..100).for_each(|i| made_up(&mut w, i, false));
    assert_eq!(locked_ones(&w), 1 + FAVOURS);
    w.pass(HOUR);
    (200..350).for_each(|i| made_up(&mut w, i, true));
    assert_eq!(locked_ones(&w), 1 + FAVOURS + FAVOURS_ON_RADIO);
    assert_eq!(w.n.mails_to(1), 1, "none of it fills the mailbox");
    assert_eq!(waiting(&mut w, 2).len(), 1 + FAVOURS + FAVOURS_ON_RADIO);
    let sent = w.dm(1, "M bob hello");
    assert!(!sent.contains("Not sent") && w.n.mails_to(1) == 2, "{sent}");
    // It's the first to go, and gets through
    w.pass(2 * HOUR);
    let first = w.passed.iter().filter(|p| p.2 == real).count();
    assert!(first > 0 && 4 * first >= 3 * w.passed.len(), "{first} of {}", w.passed.len());
    w.unreachable.clear();
    w.passed.clear();
    w.pass(5 * HOUR);
    assert_eq!(w.passed[0].2, real);
    let (had, kinds) = (w.passed.len(), w.passed.iter().map(|p| p.2.clone()).collect::<std::collections::HashSet<_>>().len());
    assert!(kinds > 1 && had < 2 * FAVOURS, "{kinds} {had}");
    // The app takes what comes in the time that it names. The first ones, and not very many
    w.unreachable.insert(2);
    w.pass(HOUR);
    let other = locked(2, 1, 4, 0x33);
    (400..415).for_each(|i| made_up(&mut w, i, false));
    assert_eq!((heard(&mut w, 1, 1, 0, (4, 4), &[10]), w.n.all().filter(|m| m.room & ASKED_FOR > 0 && is_locked(m.room)).count()), (7, 1 + TRIES));
    // More than the app has sent. So it sends it once more, and then the board has it
    w.pass(20_000);
    assert!(w.overhears(&other, 0, false));
    assert_eq!(heard(&mut w, 1, 1, 0, (1, 4), &[10]), 0);
    w.unreachable.clear();
    w.passed.clear();
    // He gives no sign of life, so that is every four hours after a while
    let mut hours = 0;
    while !w.passed.iter().any(|p| p.2 == other) {
        w.pass(HOUR);
        hours += 1;
        assert!(hours <= 36);
    }
    w.pass(HOUR);
    assert!(!w.n.all().any(|m| is_locked(m.room) && m.room & (ASKED_FOR | ON_RADIO) == ASKED_FOR), "the rubbish with the same receipts goes too");
    sound(&mut w);
}

/// The app of the sender must not guess that a message arrived because it isn't in the queue any
/// more: it could also have made room for another one. So the board says it.
#[test]
fn the_sender_hears_that_it_is_on_the_phone() {
    let states = |w: &mut World, who: u8| waiting(w, who).iter().map(|m| (m.0, m.3, m.4)).collect::<Vec<_>>();
    let have = |w: &mut World, who: u8, id: u32| asks(w, who, &[&[11, 1][..], &var(id)].concat(), 156).take(2)[1];
    let seen = |w: &mut World, who: u8, id: u32| asks(w, who, &[&[14, 1][..], &var(id)].concat(), 156).take(2)[1];
    let mut w = casa();
    has_app(&mut w, 2);
    w.unreachable.insert(2);
    // Alice has no such app, so there is nobody to tell
    assert!(w.overhears(&locked(2, 1, 3, 0x10), 5, true));
    let id = w.n.last_id;
    assert_eq!((have(&mut w, 2, id), w.n.all().any(|m| is_locked(m.room))), (1, false));
    // Four tries of one message, and another one. She has two radios, one of them with an app
    link(&mut w, 1, 6);
    has_app(&mut w, 6);
    let start = w.now.unix;
    for what in 0x31..0x35 {
        assert!(w.overhears(&locked(2, 1, 1, what), 0, false));
    }
    assert_eq!(heard(&mut w, 1, 1, 9, (4, 1), &[7, 8, 9, 10]), 0);
    assert!(w.overhears(&locked(2, 1, 4, 0x40), 77, true));
    let (all, mails) = (states(&mut w, 2), w.n.mails_to(1));
    assert_eq!((all.len(), mails), (5, 4));
    let mut before = vec![0; w.n.log_end as usize];
    w.disk.read(0, &mut before);
    // With one try the other three of that message go too
    for (m, new) in all.iter().zip([1, 1, 0, 0, 0]) {
        assert_eq!(have(&mut w, 2, m.0), new);
        assert_eq!(have(&mut w, 2, m.0), 0, "only once, and it isn't his any more");
    }
    // One for each message, also after a restart and after tidying. None of it for Bob, whose
    // mailbox is empty, and nothing is sent again
    let left = [(all[0].0, 4, 77), (all[1].0, 4, 7)];
    for tidy in [false, true, true] {
        assert_eq!((states(&mut w, 1), states(&mut w, 6)), (left.to_vec(), left.to_vec()));
        assert!(waiting(&mut w, 2).is_empty() && w.n.mails_to(1) == 0 && !rooms(&mut w, 2).iter().any(|r| r.0 == 200));
        assert!(rooms(&mut w, 1).contains(&(200, 8, "Queue".into())));
        let mut a = asks(&mut w, 1, &[2, 200, 0, 0], 156);
        a.take(2);
        a.var();
        a.take(3);
        a.var();
        assert_eq!(a.u8(), 4 + 16 * 4, "how long it was");
        if tidy {
            let mut new = Mem::default();
            assert!(w.n.compact(&mut w.disk, &mut new, u32::MAX));
            w.disk = new;
        }
        w = World::room(w.disk);
        w.now.unix = start + 60;
    }
    let mut chip = vec![0; w.n.log_end as usize];
    w.disk.read(0, &mut chip);
    let secret = &locked(2, 1, 4, 0x40)[10..40];
    assert!(before.windows(30).any(|x| x == secret) && !chip.windows(30).any(|x| x == secret));
    w.pass(5 * HOUR);
    assert!(w.passed.is_empty());
    // She asks once more because she didn't know yet, or a late try is on its way
    assert!(w.overhears(&locked(2, 1, 1, 0x35), 0, false));
    assert_eq!(heard(&mut w, 1, 1, 9, (1, 1), &[7, 8, 9, 10]), 0);
    assert_eq!(waiting(&mut w, 1).iter().map(|m| (m.3, m.4)).collect::<Vec<_>>(), [(0, 0), (4, 77), (4, 7)], "nobody has to wait for that one");
    // Nobody else can take it away, also not with a command, and not her own late receipt
    for who in [3, 2] {
        assert_eq!((have(&mut w, who, all[0].0), seen(&mut w, who, all[0].0)), (0, 0));
        assert!(w.dm(who, &format!("D {}", all[0].0)).contains("can't"));
    }
    assert_eq!(have(&mut w, 1, all[0].0), 0);
    assert!(states(&mut w, 1).contains(&(all[0].0, 4, 77)));
    // There is nothing to send any more
    assert!(!w.n.locked(all[0].0, &mut w.disk, &mut Buf::new()));
    // Then she has seen it. What isn't there yet can't be seen
    assert_eq!((seen(&mut w, 1, all[0].0), seen(&mut w, 1, all[0].0)), (1, 0));
    let last = w.n.last_id;
    assert_eq!(seen(&mut w, 1, last), 0);
    // Only so many of them, and they don't take the places of others
    for i in 0..MOST_DONE as u32 + 20 {
        let mut p = locked(2, 1, 2, 0);
        p[25..29].copy_from_slice(&i.to_le_bytes());
        w.n.favours = 0;
        assert!(w.overhears(&p, 1_000 + i, true));
        let id = w.n.last_id;
        assert_eq!(have(&mut w, 2, id), 1);
    }
    let left = states(&mut w, 1);
    assert_eq!(left.iter().filter(|m| m.1 == 4).count(), MOST_DONE);
    assert_eq!((left[0].2, left[MOST_DONE - 1].2), (1_019 + MOST_DONE as u32, 1_020));
    // Whoever leaves takes them along
    let date = w.now.unix.to_le_bytes();
    assert_eq!(asks(&mut w, 1, &[&[12][..], &date, b"alice"].concat(), 156).take(2), [12, 0]);
    w.pass(60_000);
    assert!(!w.n.all().any(|m| is_locked(m.room)));
}

/// Bob's app has the third try before Alice's app asks about any of them. The board only knows
/// the number of that one, and the other tries are of no use any more.
#[test]
fn one_try_on_the_phone_is_enough() {
    let have = |w: &mut World, who: u8, id: u32| asks(w, who, &[&[11, 1][..], &var(id)].concat(), 156).take(2)[1];
    let states = |w: &mut World| waiting(w, 1).iter().map(|m| (m.3, m.4)).collect::<Vec<_>>();
    let mut w = casa();
    has_app(&mut w, 1);
    has_app(&mut w, 2);
    w.unreachable.insert(2);
    // One without a number says nothing about others without one
    assert!(w.overhears(&locked(2, 1, 4, 0x50), 0, false));
    let id = w.n.last_id;
    assert_eq!(have(&mut w, 2, id), 1);
    assert!(w.overhears(&locked(2, 1, 3, 0x20), 9, true));
    let id = w.n.last_id;
    assert_eq!(have(&mut w, 2, id), 1);
    assert_eq!(states(&mut w), [(4, 9), (4, 0)]);
    assert_eq!(heard(&mut w, 1, 1, 9, (4, 3), &[7, 8, 9, 10]), 0);
    assert_eq!(heard(&mut w, 1, 1, 9, (4, 3), &[17, 18, 19, 20]), 7);
    assert_eq!(heard(&mut w, 1, 1, 9, (4, 4), &[0, 18, 19, 20]), 7);
    // Two tries that both wait, and Bob wants both. He gets one of them
    for what in [0x31, 0x32] {
        assert!(w.overhears(&locked(2, 1, 2, what), 0, false));
    }
    assert_eq!(heard(&mut w, 1, 1, 9, (2, 2), &[27, 28, 29, 30]), 0);
    let ids: Vec<u32> = waiting(&mut w, 2).iter().map(|m| m.0).collect();
    assert_eq!(ids.len(), 2);
    asks(&mut w, 2, &[&[2, 200, 8][..], &var(0), &[2], &ids[0].to_le_bytes(), &ids[1].to_le_bytes()].concat(), 156);
    assert_eq!(states(&mut w)[..2], [(10, 27), (10, 27)]);
    assert_eq!((have(&mut w, 2, ids[1]), have(&mut w, 2, ids[0])), (1, 0));
    assert_eq!(states(&mut w), [(4, 27), (4, 9), (4, 0)]);
    assert!(waiting(&mut w, 2).is_empty());
    // Somebody near makes up a receipt for another message, with a number that was in the air.
    // Only Alice's app says what belongs together, so that one stays
    assert!(w.overhears(&locked(2, 1, 2, 0x70), 0, false));
    let id = w.n.last_id;
    assert!(w.overhears(&locked(2, 1, 6, 0x71), 37, true));
    assert_eq!(heard(&mut w, 1, 1, 9, (1, 2), &[37, 38, 39, 40]), 0);
    let id = waiting(&mut w, 2).iter().map(|m| m.0).find(|x| *x > id + 1).unwrap();
    assert_eq!(have(&mut w, 2, id), 1);
    assert_eq!(waiting(&mut w, 2).iter().map(|m| (m.3, m.4)).collect::<Vec<_>>(), [(1, 37)]);
    // Alice hears it for that one too. For her app the number is the same
    assert_eq!(states(&mut w), [(4, 37), (1, 37), (4, 27), (4, 9), (4, 0)]);
    let id = waiting(&mut w, 2)[0].0;
    assert_eq!(have(&mut w, 2, id), 1);
    assert_eq!(states(&mut w), [(4, 37), (4, 37), (4, 27), (4, 9), (4, 0)]);
    // The other way round: what Alice has named stays if he only has the one with that receipt
    assert!(w.overhears(&locked(2, 1, 2, 0x72), 0, false));
    let real = w.n.last_id;
    assert!(w.overhears(&locked(2, 1, 6, 0x73), 47, true));
    let other = w.n.last_id;
    assert!(real < other);
    assert_eq!(heard(&mut w, 1, 1, 9, (1, 2), &[47, 48, 49, 50]), 0);
    assert_eq!(have(&mut w, 2, other), 1);
    assert_eq!(waiting(&mut w, 2).iter().map(|m| (m.3, m.4)).collect::<Vec<_>>(), [(2, 47)]);
    // The chip can't be read for a moment. Then it's still there, and the app says it again
    assert!(w.overhears(&locked(2, 1, 5, 0x60), 60, true));
    let id = w.n.last_id;
    let at = w.n.numbered(id).unwrap().at as usize;
    let was = w.disk.data[at + 3];
    w.disk.data[at + 3] = !was;
    assert_eq!(have(&mut w, 2, id), 0);
    w.disk.data[at + 3] = was;
    assert_eq!((have(&mut w, 2, id), states(&mut w)[0]), (1, (4, 60)));
}

/// Hundreds can wait after a holiday, and while the board reads the radio hears nothing.
#[test]
fn many_at_once_are_one_pass() {
    let mut w = casa();
    has_app(&mut w, 1);
    has_app(&mut w, 2);
    let many = MAILBOX as u32 - 10;
    // Two tries of each message, and the numbers have bytes that the log takes apart
    let receipt = |i: u32| [0xFF00_00FF, 0xFFFF_0000, 0x00FF_FF00, 0xFFFF_FF00, 0x0100_FFFF, 0x0101_0101][i as usize % 6] ^ (i / 6) << 9;
    for i in 0..many {
        let mut raw = [0u8; RECEIPTS + 1 + 36];
        raw[..4].copy_from_slice(&receipt(i / 2).to_le_bytes());
        raw[4..8].copy_from_slice(&[9; 4]);
        raw[RECEIPTS + 1..].copy_from_slice(&locked(2, 1, 2, i as u8));
        assert!(w.n.save_locked(QUEUE_ROOM | ASKED_FOR | ON_RADIO, 0, 1, w.now.unix, &raw, &mut w.disk));
        let m = *w.n.numbered(w.n.last_id).unwrap();
        assert_eq!(first_receipt(&m, &mut w.disk), Some(receipt(i / 2)));
    }
    let first = w.n.last_id + 1 - many;
    let all = |w: &World| w.n.all().filter(|m| is_locked(m.room)).map(|m| (m.id - first, m.room & DONE > 0)).collect::<Vec<_>>();
    // Of messages 0 to 9 both tries, once the later one first, and of 10 to 14 only one
    let ids = [1, 0, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 22, 25, 26, 28];
    let q = |ids: &[u32]| [&[11, ids.len() as u8][..], &ids.iter().flat_map(|i| var(first + i)).collect::<Vec<_>>()].concat();
    w.disk.read = 0;
    assert_eq!(asks(&mut w, 2, &q(&ids), 156).take(2), [11, 15]);
    assert!(w.disk.read < many as usize * 20 * 2 + 25 * 600, "{}", w.disk.read);
    let left = all(&w);
    assert_eq!(left[..15], [1, 2, 4, 6, 8, 10, 12, 14, 16, 18, 20, 22, 25, 26, 28].map(|i| (i, true)));
    assert_eq!((left[15], left.len()), ((30, false), many as usize - 15));
    // More than fit in one pass
    let ids: Vec<u32> = (0..40).map(|i| 30 + 2 * i).collect();
    assert_eq!(asks(&mut w, 2, &q(&ids), 156).take(2), [11, 40]);
    // Cut off after more than one pass: nothing happens
    let ids: Vec<u32> = (0..33).map(|i| 115 + i).collect();
    let (mut cut, before) = (q(&ids), all(&w));
    cut.pop();
    assert_eq!((asks(&mut w, 2, &cut, 156).take(1), all(&w)), (vec![255], before));
    // The same from Alice, whose radio got the receipts
    let ids: Vec<u32> = (0..5).map(|i| 115 + 2 * i).collect();
    let before = all(&w).len();
    assert_eq!((asks(&mut w, 1, &q(&ids), 156).take(2), all(&w).len()), (vec![11, 0], before - 5), "they are on the radio already");
    // And she has seen those that are on his phone, all in one question
    let ids: Vec<u32> = all(&w).iter().filter(|m| m.1).map(|m| m.0).collect();
    let q = [&[14, ids.len() as u8][..], &ids.iter().flat_map(|i| var(first + i)).collect::<Vec<_>>()].concat();
    let most = MOST_DONE.min(55);
    assert_eq!((ids.len(), asks(&mut w, 1, &q, 156).take(2)), (most, vec![14, most as u8]));
    assert!(all(&w).iter().all(|m| !m.1));
    // Whatever Alice didn't ask about costs nothing here
    assert!(w.overhears(&locked(2, 1, 9, 9), 0, false));
    let id = w.n.last_id;
    w.disk.read = 0;
    assert!(w.n.on_radio(id, true, &mut w.disk) && w.disk.read < 1000, "{}", w.disk.read);
}

/// Half a number can be the one of another message: 0x0100_002A without its end is 42.
#[test]
fn half_a_number_deletes_nothing() {
    let mut stopped = 0;
    for (nth, bytes) in (1..40).flat_map(|n| (0..24).map(move |b| (n, b))) {
        let mut w = casa();
        has_app(&mut w, 1);
        has_app(&mut w, 2);
        w.unreachable.insert(2);
        for (what, number) in [(0x31, 42), (0x41, 0x0100_002A), (0x51, 0x0100_002A)] {
            assert!(w.overhears(&locked(2, 1, 1 + (what >> 5) as usize, what), 0, false));
            assert_eq!(heard(&mut w, 1, 1, 9, (1, 1 + (what >> 5)), &[number, 7, 8, 9]), 0);
        }
        let all = |w: &mut World| waiting(w, 2).iter().map(|m| (m.0, m.4)).collect::<Vec<_>>();
        let before = all(&mut w);
        assert_eq!(before.iter().map(|m| m.1).collect::<Vec<_>>(), [0x0100_002A, 0x0100_002A, 42]);
        w.disk.stop = (nth + 1, bytes);
        let done = asks(&mut w, 2, &[&[11, 1][..], &var(before[0].0)].concat(), 156).take(2)[1];
        stopped += (done == 0) as u32;
        w.disk.stop = (0, 0);
        let left = all(&mut w);
        assert!(left.contains(&before[2]), "{nth} {bytes}");
        assert!(done == 0 || left.len() == 1, "{nth} {bytes} {left:?}");
    }
    assert!(stopped > 20, "{stopped}");
    // The radio doesn't get half a packet either
    let mut w = casa();
    assert!(w.overhears(&locked(2, 1, 4, 0x31), 9, false));
    let (id, mut whole, mut out) = (w.n.last_id, Buf::new(), Buf::new());
    assert!(w.n.locked(id, &mut w.disk, &mut whole));
    for bytes in 0..90 {
        w.disk.stop = (2, bytes);
        assert!(!w.n.locked(id, &mut w.disk, &mut out), "{bytes}");
    }
    assert!(w.n.locked(id, &mut w.disk, &mut out) && out.get() == whole.get());
}

/// The chip can't be read for a moment, at any moment of "did you hear it?"
#[test]
fn did_you_hear_it_if_the_chip_stops() {
    let mut answers = std::collections::BTreeMap::new();
    let mut start = casa();
    has_app(&mut start, 1);
    has_app(&mut start, 2);
    start.unreachable.insert(2);
    for what in [0x31, 0x41] {
        assert!(start.overhears(&locked(2, 1, 1, what), 0, false));
    }
    let data = start.disk.data.clone();
    let mut w = start;
    for (tries, nth, bytes) in (1..3).flat_map(|t| (1..12).flat_map(move |n| (0..80).step_by(3).map(move |b| (t, n, b)))) {
        w.disk.data = data.clone();
        *w.n = Node::new();
        w.n.boot(&mut w.disk, 7);
        w.n.hall = true;
        let ask = |w: &mut World| heard(w, 1, 1, 9, (tries, 1), &[6, 7, 8, 9]);
        let named = |w: &mut World| waiting(w, 1).iter().filter(|m| m.4 == 6).count();
        w.disk.stop = (nth + 1, bytes);
        let result = ask(&mut w);
        w.disk.stop = (0, 0);
        *answers.entry((tries, result)).or_insert(0) += 1;
        if tries == 2 {
            // Both are from the app. 0 only if both have their numbers
            assert!(result == 5 || (result == 0 && named(&mut w) == 2), "{nth} {bytes} {result}");
            assert_eq!((ask(&mut w), named(&mut w)), (0, 2), "{nth} {bytes}");
        } else {
            // One of them is something else, and that the other one can't be read doesn't change it
            assert!([5, 7].contains(&result), "{nth} {bytes} {result}");
            assert_eq!((ask(&mut w), named(&mut w)), (7, 2), "{nth} {bytes}");
            // One more is one more
            assert!(w.overhears(&locked(2, 1, 1, 0x51), 0, false));
            assert_eq!((ask(&mut w), named(&mut w)), (0, 3), "{nth} {bytes}");
        }
    }
    assert!(answers[&(1, 5)] > 50 && answers[&(2, 5)] > 50 && answers.len() == 4, "{answers:?}");
    // If one is damaged for good, that says nothing about the others
    w.disk.data = data;
    *w.n = Node::new();
    w.n.boot(&mut w.disk, 7);
    w.n.hall = true;
    let at = w.n.all().find(|m| is_locked(m.room)).unwrap().at as usize;
    w.disk.data[at + 3 + LOCKED] = 0;
    assert_eq!(heard(&mut w, 1, 1, 9, (1, 1), &[6, 7, 8, 9]), 0);
}

/// Somebody makes up more packets of that length than there are places for one message. The next
/// one that the app sends still counts, and gets its place. But not if there is another one again.
#[test]
fn more_than_there_are_places_for() {
    for (before, since) in (TRIES - 1..19).flat_map(|b| (1..4).map(move |s| (b, s))) {
        let mut w = casa();
        w.unreachable.insert(2);
        let packet = |i: usize| {
            let mut p = locked(2, 1, 1, 0x11);
            p[10] = i as u8;
            p
        };
        for i in 0..before {
            assert!(w.overhears(&packet(i), 0, false));
        }
        let ask = |w: &mut World, tries: u8| heard(w, 1, 1, 9, (tries, 1), &[6, 7, 8, 9]);
        let named = |w: &mut World| waiting(w, 1).iter().filter(|m| m.4 == 6).map(|m| m.0).collect::<Vec<_>>();
        let what = |w: &mut World, id: u32| {
            let mut out = Buf::new();
            assert!(w.n.locked(id, &mut w.disk, &mut out));
            parts(out.get()).2[10] as usize
        };
        for _ in 0..4 {
            // Even if the app says that it sent as many as there are places for
            let tries = if before > TRIES { TRIES as u8 } else { 1 };
            assert_eq!((ask(&mut w, tries), named(&mut w).len()), (7, before.min(TRIES)), "{before}");
        }
        // Whoever plays packets again comes later than the real one, so the first ones get a place
        let all = named(&mut w).into_iter().rev().map(|id| what(&mut w, id)).collect::<Vec<_>>();
        assert!(all.into_iter().eq(0..before.min(TRIES)), "{before}");
        for i in 0..since {
            assert!(w.overhears(&packet(before + i), 0, false));
        }
        if since > 1 {
            assert_eq!(ask(&mut w, since as u8 - 1), 7, "{before} {since}");
            continue;
        }
        assert_eq!((ask(&mut w, 1), named(&mut w).len()), (0, TRIES), "{before}");
        let id = named(&mut w)[0];
        assert_eq!(what(&mut w, id), before);
    }
}

/// However it is interrupted, and whatever comes in between: never more than eight for one message,
/// and no packet twice.
#[test]
fn eight_places_and_nothing_twice() {
    let packet = |i: u8| {
        let mut p = locked(2, 1, 1, 0x11);
        p[10] = i;
        p
    };
    for (first, since, tries) in [(8, 0, 1), (9, 8, 8), (9, 8, 1), (10, 3, 3), (3, 8, 8), (16, 8, 8), (12, 4, 4), (11, 1, 1)] {
        for (fail, time) in (0..60).flat_map(|f| [(f, [0, 60]), (f, [60, 0])]) {
            let mut w = casa();
            w.unreachable.insert(2);
            // Long before the others, so it only matters if the app asks about a longer time
            assert!(w.overhears(&packet(99), 0, false));
            w.now.unix += 30;
            for i in 0..first {
                assert!(w.overhears(&packet(i), 0, false));
            }
            w.disk.fail = fail;
            heard(&mut w, 1, 1, 0, (1, 1), &[6, 7, 8, 9]);
            for i in first..first + since {
                w.overhears(&packet(i), 0, false);
            }
            w.disk.fail = 0;
            for ago in time {
                let result = heard(&mut w, 1, 1, ago, (tries, 1), &[6, 7, 8, 9]);
                // The same question once more, because the answer got lost
                let (there, end) = (waiting(&mut w, 1), w.n.log_end);
                assert_eq!((heard(&mut w, 1, 1, ago, (tries, 1), &[6, 7, 8, 9]), waiting(&mut w, 1), w.n.log_end), (result, there, end), "{first} {since} {fail} {ago}");
                let (mut all, mut out, mut named) = (vec![], Buf::new(), vec![]);
                for m in waiting(&mut w, 1) {
                    assert!(w.n.locked(m.0, &mut w.disk, &mut out));
                    all.push(parts(out.get()).2[10]);
                    if m.4 == 6 {
                        named.push(parts(out.get()).2[10]);
                    }
                }
                assert!(named.len() <= TRIES, "{first} {since} {fail} {ago}: {named:?}");
                let many = all.len();
                all.sort();
                all.dedup();
                assert_eq!(all.len(), many, "{first} {since} {fail} {ago}");
                // All that the app has sent since are there, if it's so many
                if fail == 0 && ago == 0 && since > 0 && since <= tries {
                    assert_eq!(result, 0);
                    assert!((first..first + since).all(|i| named.contains(&i)), "{named:?}");
                }
            }
        }
    }
}

/// Interrupted at any write, and then Bob's radio confirms one of the two tries. That is certain.
#[test]
fn what_is_confirmed_is_certain() {
    for (tries, fail, which) in (1..3).flat_map(|t| (0..12).flat_map(move |f| [(t, f, 0x31), (t, f, 0x32)])) {
        let mut w = casa();
        has_app(&mut w, 1);
        has_app(&mut w, 2);
        w.unreachable.insert(2);
        for what in [0x31, 0x32] {
            assert!(w.overhears(&locked(2, 1, 2, what), 0, false));
        }
        w.disk.fail = fail;
        heard(&mut w, 1, 1, 9, (tries, 2), &[6, 7, 8, 9]);
        w.disk.fail = 0;
        assert_eq!(heard(&mut w, 1, 1, 9, (tries, 2), &[6, 7, 8, 9]), if tries == 2 { 0 } else { 7 });
        assert!(w.overhears(&locked(2, 1, 2, which), 7, true));
        assert_eq!(waiting(&mut w, 1).iter().map(|m| (m.3, m.4)).collect::<Vec<_>>(), [(3, 6)], "{tries} {fail}");
        assert_eq!(heard(&mut w, 1, 1, 9, (tries, 2), &[6, 7, 8, 9]), 0, "{tries} {fail}");
        // And it's the one that was confirmed
        let (id, mut out) = (waiting(&mut w, 1)[0].0, Buf::new());
        assert!(w.n.locked(id, &mut w.disk, &mut out) && parts(out.get()).2 == locked(2, 1, 2, which));
    }
    // His radio confirms one that isn't here. Of the two that are, one is still something else
    let mut w = casa();
    has_app(&mut w, 1);
    has_app(&mut w, 2);
    w.unreachable.insert(2);
    for what in [0x31, 0x41] {
        assert!(w.overhears(&locked(2, 1, 2, what), 0, false));
    }
    assert_eq!(heard(&mut w, 1, 1, 9, (1, 2), &[6, 7, 8, 9]), 7);
    assert!(w.overhears(&locked(2, 1, 2, 0x51), 7, true));
    assert_eq!(waiting(&mut w, 1).iter().map(|m| (m.3, m.4)).collect::<Vec<_>>(), [(3, 6)]);
    assert_eq!(heard(&mut w, 1, 1, 9, (1, 2), &[6, 7, 8, 9]), 7);
}

/// Two messages without an app, and a receipt with the number of one comes with the packet of the
/// other one. Nobody can say which one that is about, so nothing changes.
#[test]
fn a_number_of_another_one_confirms_nothing() {
    for app in [false, true] {
        let mut w = casa();
        if app {
            has_app(&mut w, 2);
        }
        w.unreachable.insert(2);
        assert!(w.overhears(&locked(2, 1, 2, 0x31), 7, false));
        assert!(w.overhears(&locked(2, 1, 3, 0x41), 0, false));
        let before = waiting(&mut w, 1);
        assert!(w.overhears(&locked(2, 1, 3, 0x41), 7, true));
        assert_eq!((waiting(&mut w, 1), before.len()), (before, 2));
        // A later try of the first one can have the same number, because there are only four
        assert!(w.overhears(&locked(2, 1, 2, 0x35), 7, true));
        assert_eq!(waiting(&mut w, 1).iter().map(|m| (m.3, m.4)).collect::<Vec<_>>(), if app { vec![(0, 0), (1, 7)] } else { vec![(0, 0)] });
    }
    // Packets that are here already cost one look, as long as they come without a receipt
    let mut w = casa();
    for i in 0..15 {
        assert!(w.overhears(&locked(2, 1, 1 + i % 5, i as u8 * 16), 0, false));
    }
    w.disk.read = 0;
    assert!(w.overhears(&locked(2, 1, 5, 14 * 16), 0, false));
    assert!(w.overhears(&locked(2, 1, 5, 14 * 16), 0, true));
    assert!(w.overhears(&locked(2, 1, 5, 14 * 16), 9, false));
    assert!(w.disk.read <= 3 * 260, "{}", w.disk.read);
}

/// The mailbox has few places left. If not all that could be it get one, the real one may be
/// without. But what is left from an interrupted question doesn't matter.
#[test]
fn the_last_places() {
    let nearly_full = |free: usize| {
        let mut w = casa();
        w.unreachable.insert(2);
        let mut raw = [0u8; RECEIPTS + 1 + 20];
        raw[RECEIPTS + 1..].copy_from_slice(&locked(2, 1, 2, 0x99)[..20]);
        while w.n.mail_full(0, 1).is_none() {
            raw[..4].copy_from_slice(&(w.n.last_id + 1000).to_le_bytes());
            assert!(w.n.save_locked(QUEUE_ROOM | ASKED_FOR, 0, 1, w.now.unix - 9000, &raw, &mut w.disk));
        }
        for _ in 0..free {
            let m = *w.n.all().find(|m| is_locked(m.room)).unwrap();
            assert!(w.n.erase(&m, &mut w.disk));
        }
        for what in [0x31, 0x41] {
            assert!(w.overhears(&locked(2, 1, 1, what), 0, false));
        }
        w
    };
    for (free, result) in [(0, 2), (1, 2), (2, 0)] {
        assert_eq!(heard(&mut nearly_full(free), 1, 1, 9, (2, 1), &[6, 7, 8, 9]), result, "{free}");
    }
    let mut one = 0;
    for stop in 0..2 * MAILBOX.min(MAILS / 2) + 20 {
        let mut w = nearly_full(2);
        w.disk.stop = (stop + 1, 0);
        heard(&mut w, 1, 1, 9, (1, 1), &[6, 7, 8, 9]);
        w.disk.stop = (0, 0);
        let named = |w: &World| w.n.all().filter(|m| m.room & UNSURE > 0).count();
        if named(&w) == 1 {
            one += 1;
            assert!(w.overhears(&locked(2, 1, 1, 0x51), 0, false));
            assert_eq!((heard(&mut w, 1, 1, 9, (1, 1), &[6, 7, 8, 9]), named(&w)), (0, 1), "{stop}");
        }
    }
    assert!(one > 0);
}

/// More than there are places for, and the chip stops after some of them have one. Then two more come. None of them
/// is certain, so the first ones still get the places.
#[test]
fn the_first_ones_keep_their_places() {
    let mut some = 0;
    for stop in 12..60 {
        let mut w = casa();
        w.unreachable.insert(2);
        let packet = |i: u8| {
            let mut p = locked(2, 1, 1, 0x11);
            p[10] = i;
            p
        };
        for i in 0..11 {
            assert!(w.overhears(&packet(i), 0, false));
        }
        w.disk.stop = (stop + 1, 0);
        heard(&mut w, 1, 1, 9, (1, 1), &[6, 7, 8, 9]);
        w.disk.stop = (0, 0);
        some += (1..8).contains(&waiting(&mut w, 1).iter().filter(|m| m.4 == 6).count()) as u8;
        for i in 11..13 {
            assert!(w.overhears(&packet(i), 0, false));
        }
        assert_eq!(heard(&mut w, 1, 1, 9, (1, 1), &[6, 7, 8, 9]), 7);
        let mut out = Buf::new();
        let mut named: Vec<u8> = vec![];
        for id in waiting(&mut w, 1).iter().filter(|m| m.4 == 6).map(|m| m.0) {
            assert!(w.n.locked(id, &mut w.disk, &mut out));
            named.push(parts(out.get()).2[10]);
        }
        named.sort();
        assert_eq!(named, [0, 1, 2, 3, 4, 5, 6, 7], "{stop}");
    }
    assert!(some >= 5, "{some}");
}

/// Nobody answered for the first round, so the app asks for both after the second one. What is
/// uncertain about the first one says nothing about the second one.
#[test]
fn each_round_for_itself() {
    let mut w = casa();
    w.unreachable.insert(2);
    for what in [0x31, 0x41] {
        assert!(w.overhears(&locked(2, 1, 1, what), 0, false));
    }
    w.now.unix += 60;
    assert!(w.overhears(&locked(2, 1, 1, 0x51), 0, false));
    assert_eq!(heard_between(&mut w, 1, 1, (60, 60), (1, 1), &[6, 7, 8, 9]), 7);
    assert_eq!(heard_between(&mut w, 1, 1, (0, 0), (1, 1), &[6, 7, 8, 9]), 0);
}

/// 0 means that nobody knows the number, also if an app says so.
#[test]
fn zero_is_no_number() {
    let mut w = casa();
    has_app(&mut w, 1);
    has_app(&mut w, 2);
    w.unreachable.insert(2);
    for blocks in [1, 2] {
        assert!(w.overhears(&locked(2, 1, blocks as usize, 0x31), 0, false));
        assert_eq!(heard(&mut w, 1, 1, 9, (1, blocks), &[0, 7, 8, 9]), 0);
    }
    let all = waiting(&mut w, 2);
    assert_eq!(all.len(), 2);
    assert_eq!(asks(&mut w, 2, &[&[11, 1][..], &var(all[0].0)].concat(), 156).take(2), [11, 1]);
    assert_eq!(waiting(&mut w, 2), all[1..]);
}

/// The power fails while the other try goes. The board only says that all is done if it is.
#[test]
fn no_other_try_is_left_behind() {
    for power in 0..200 {
        let mut w = casa();
        has_app(&mut w, 1);
        has_app(&mut w, 2);
        w.unreachable.insert(2);
        for what in [0x31, 0x32] {
            assert!(w.overhears(&locked(2, 1, 2, what), 0, false));
        }
        assert_eq!(heard(&mut w, 1, 1, 9, (2, 2), &[27, 28, 29, 30]), 0);
        let id = waiting(&mut w, 2)[0].0;
        w.disk.power = Some(power);
        let done = asks(&mut w, 2, &[&[11, 1][..], &var(id)].concat(), 156).take(2)[1];
        w.disk.power = None;
        *w.n = Node::new();
        w.n.boot(&mut w.disk, 7);
        w.n.hall = true;
        let left = waiting(&mut w, 2);
        assert!(done == 0 || left.is_empty(), "{power} {left:?}");
        for m in left {
            asks(&mut w, 2, &[&[11, 1][..], &var(m.0)].concat(), 156);
        }
        assert_eq!(waiting(&mut w, 1).iter().map(|m| (m.0, m.3)).collect::<Vec<_>>(), [(id, 4)], "{power}");
    }
}

/// Alice and Carol both wrote to Bob, two tries each, and somehow their apps name the same number.
#[test]
fn only_their_own_tries_go() {
    let mut w = casa();
    for who in [1, 2, 3] {
        has_app(&mut w, who);
    }
    w.unreachable.insert(2);
    for (from, what) in [(1, 0x31), (1, 0x32), (3, 0x51), (3, 0x52)] {
        assert!(w.overhears(&locked(2, from, 2, what), 0, false));
    }
    for who in [1, 3] {
        assert_eq!(heard(&mut w, who, 1, 9, (2, 2), &[27, 28, 29, 30]), 0);
    }
    let all = |w: &mut World| waiting(w, 2).iter().map(|m| (m.0, m.1)).collect::<Vec<_>>();
    let before = all(&mut w);
    assert_eq!(before.iter().map(|m| m.1).collect::<Vec<_>>(), [2, 2, 0, 0]);
    let say = |w: &mut World, who: u8, what: u8, id: u32| asks(w, who, &[&[what, 1][..], &var(id)].concat(), 156).take(2)[1];
    let start = w.disk.data.clone();
    // It's none of Carol's business what Alice wrote, and nobody has seen what isn't there yet
    assert_eq!((say(&mut w, 3, 11, before[2].0), say(&mut w, 1, 14, before[2].0), say(&mut w, 2, 14, before[2].0)), (0, 0, 0));
    assert_eq!(all(&mut w), before);
    assert_eq!(say(&mut w, 2, 11, before[0].0), 1);
    assert_eq!(all(&mut w), before[2..]);
    // The chip fails once, at any moment. The board only says that all is done if it is
    let safe = w.disk.data.clone();
    let mut failed = 0;
    for fail in 2..12 {
        w.disk.data = safe.clone();
        *w.n = Node::new();
        w.n.boot(&mut w.disk, 7);
        w.n.hall = true;
        assert_eq!(all(&mut w), before[2..]);
        w.disk.fail = fail;
        let done = say(&mut w, 2, 11, before[3].0);
        w.disk.fail = 0;
        assert!(done == 0 || all(&mut w).is_empty(), "{fail}");
        failed += (done == 0) as u8;
        for m in all(&mut w) {
            say(&mut w, 2, 11, m.0);
        }
        assert!(all(&mut w).is_empty());
        // Whichever of the two it is
        assert_eq!(waiting(&mut w, 1).iter().map(|m| m.3).collect::<Vec<_>>(), [4], "{fail}");
    }
    assert!((3..10).contains(&failed), "{failed}");
    // One from each of them in the same question
    w.disk.data = start;
    *w.n = Node::new();
    w.n.boot(&mut w.disk, 7);
    w.n.hall = true;
    assert_eq!(asks(&mut w, 2, &[&[11, 2][..], &var(before[0].0), &var(before[2].0)].concat(), 156).take(2), [11, 2]);
    for (who, id) in [(3, before[0].0), (1, before[2].0)] {
        assert_eq!(waiting(&mut w, who).iter().map(|m| (m.0, m.3)).collect::<Vec<_>>(), [(id, 4)]);
    }
}

/// The power fails at any moment while Bob's app says that it has it.
#[test]
fn what_is_on_the_phone_is_there_or_done() {
    for power in 0..120 {
        let mut w = casa();
        has_app(&mut w, 1);
        has_app(&mut w, 2);
        assert!(w.overhears(&locked(2, 1, 3, 0x20), 5, true));
        let id = w.n.last_id;
        w.disk.power = Some(power);
        let mut out = Buf::new();
        w.n.ask(&[2; 32], &crate::sync::Question { text: &[&[11, 1][..], &var(id)].concat(), sent: w.now.unix, most: 156 }, w.now, &mut w.disk, &mut out);
        w.disk.power = None;
        *w.n = Node::new();
        w.n.boot(&mut w.disk, 7);
        w.n.hall = true;
        let state = waiting(&mut w, 1);
        assert!(state.len() == 1 && state[0].0 == id && matches!(state[0].3, 1 | 4) && state[0].4 == 5, "{power} {state:?}");
        asks(&mut w, 2, &[&[11, 1][..], &var(id)].concat(), 156);
        assert_eq!(waiting(&mut w, 1).iter().map(|m| m.3).collect::<Vec<_>>(), [4], "{power}");
    }
}

/// Bob's radio couldn't open it, because Alice wasn't among his contacts yet, and ignores the
/// same packet from now on. Only her app can help, with a new try.
#[test]
fn the_sender_hears_that_it_is_wanted_again() {
    let mut w = casa();
    has_app(&mut w, 1);
    has_app(&mut w, 2);
    w.unreachable.insert(2);
    let state = |w: &mut World| waiting(w, 1).iter().map(|m| m.3).collect::<Vec<_>>();
    let again = |w: &mut World, id: u32| asks(w, 2, &[&[2, 200, 8][..], &var(0), &[1], &id.to_le_bytes()].concat(), 156).take(2);
    assert!(w.overhears(&locked(2, 1, 4, 0x20), 0, false));
    let id = w.n.last_id;
    // Nobody else can ask for it, also not the one who wrote it
    for who in [1, 3] {
        asks(&mut w, who, &[&[2, 200, 8][..], &var(0), &[1], &id.to_le_bytes()].concat(), 156);
        assert_eq!(state(&mut w), [0]);
    }
    assert_eq!((again(&mut w, id), state(&mut w)), (vec![2, 0], vec![8]));
    // Asking once more changes nothing on the chip
    let end = w.n.log_end;
    again(&mut w, id);
    assert_eq!(w.n.log_end, end);
    // The other questions work as before, and it still counts for the places
    assert_eq!((heard(&mut w, 1, 1, 9, (1, 4), &[1, 2, 3, 4]), state(&mut w)), (0, vec![10]));
    w.pass(HOUR);
    assert!(!w.passed.is_empty());
    for tidy in [false, true] {
        if tidy {
            let mut new = Mem::default();
            assert!(w.n.compact(&mut w.disk, &mut new, u32::MAX));
            w.disk = new;
        }
        *w.n = Node::new();
        w.n.boot(&mut w.disk, 7);
        w.n.hall = true;
        assert_eq!(state(&mut w), [10]);
    }
    // Her new try gets through, and the old one goes with it
    w.pass(HOUR);
    assert!(w.overhears(&locked(2, 1, 4, 0x24), 0, false));
    assert_eq!((heard(&mut w, 1, 1, 9, (1, 4), &[1, 2, 3, 4]), state(&mut w)), (0, vec![2, 10]));
    assert!(w.overhears(&locked(2, 1, 4, 0x25), 3, true));
    assert_eq!(state(&mut w), [3], "nobody wants it any more");
    let id = waiting(&mut w, 1)[0].0;
    // His phone was away just then, so he wants it again
    assert_eq!((again(&mut w, id), state(&mut w)), (vec![2, 0], vec![10]));
    // This time his radio takes the same packet
    w.unreachable.clear();
    w.pass(2 * HOUR);
    assert_eq!(state(&mut w), [3]);
    w.unreachable.insert(2);
    // Rubbish doesn't get more places by that
    for i in 0..60 {
        let mut p = locked(2, 1, 2, 0);
        p[25] = i;
        assert!(w.overhears(&p, 0, false));
        let id = w.n.last_id;
        again(&mut w, id);
    }
    assert_eq!(waiting(&mut w, 2).len(), 1 + FAVOURS);
    sound(&mut w);
}

/// "Come at 5pm tomorrow. No, at 6pm": the same length, and different only in the first block,
/// like two tries of one message. Found by a review: the second one used to disappear.
#[test]
fn a_correction_is_not_another_try() {
    let mut w = casa();
    w.unreachable.insert(2);
    let five: Vec<_> = (0x20..0x24).map(|what| locked(2, 1, 2, what)).collect();
    let six: Vec<_> = (0x24..0x28).map(|what| locked(2, 1, 2, what)).collect();
    for p in five.iter().chain(&six) {
        assert!(w.overhears(p, 0, false));
        w.pass(5_000);
    }
    assert_eq!(w.n.all().filter(|m| is_locked(m.room)).count(), 2);
    w.unreachable.clear();
    w.passed.clear();
    w.pass(5 * HOUR);
    let got: HashSet<_> = w.passed.iter().map(|p| p.2.clone()).collect();
    assert!(five.iter().any(|p| got.contains(p)) && six.iter().any(|p| got.contains(p)) && w.passed.len() == 2);
    sound(&mut w);
}

/// "OK" and "yes" are equally long. If the board only heard the second one, the app of the
/// sender has to know that it doesn't have the first.
#[test]
fn a_later_message_is_not_an_earlier_one() {
    let mut w = casa();
    w.unreachable.insert(2);
    w.pass(30_000);
    assert!(w.overhears(&locked(2, 1, 1, 0x40), 0, false));
    assert_eq!(heard_between(&mut w, 1, 1, (30, 24), (2, 1), &[1, 2, 3, 4]), 7);
    assert_eq!(waiting(&mut w, 1)[0].3, 0, "nobody has asked for that one yet");
    assert_eq!(heard_between(&mut w, 1, 1, (1, 1), (1, 1), &[5, 6, 7, 8]), 0);
    // An app that mixes up the two still gets an answer
    assert_eq!(heard_between(&mut w, 1, 1, (1, 60_000), (1, 1), &[5, 6, 7, 8]), 0);
}

/// A late try has two bytes more, which may take another block. Its receipt still says which
/// message it is, so the earlier tries go too.
#[test]
fn a_longer_try_confirms_the_shorter_ones() {
    let mut w = casa();
    has_app(&mut w, 2);
    w.unreachable.insert(2);
    for what in 0x41..0x44 {
        assert!(w.overhears(&locked(2, 1, 1, what), 0, false));
    }
    assert_eq!(heard(&mut w, 1, 1, 9, (3, 1), &[1, 2, 3, 4]), 0);
    // One of them is on the radio already, and another one waits to be sent again
    let ids: Vec<u32> = waiting(&mut w, 2).iter().map(|m| m.0).collect();
    assert!(w.n.on_radio(ids[0], true, &mut w.disk));
    assert_eq!(waiting(&mut w, 2).len(), 1);
    for what in 0x44..0x46 {
        assert!(w.overhears(&locked(2, 1, 1, what), 0, false));
    }
    assert_eq!((heard(&mut w, 1, 1, 9, (2, 1), &[1, 2, 3, 4]), waiting(&mut w, 2).len()), (0, 3));
    assert!(w.overhears(&locked(2, 1, 2, 0x47), 3, true));
    assert_eq!(waiting(&mut w, 2).iter().map(|m| m.3 & 1).collect::<Vec<_>>(), [1]);
    sound(&mut w);
}

/// The power fails at any moment while the oldest one makes room, or while the app asks.
#[test]
fn a_power_cut_takes_nothing_from_the_queue() {
    let real = |i: u32| {
        let mut p = locked(2, 1, 2, 0);
        p[25..29].copy_from_slice(&i.to_le_bytes());
        p
    };
    let packets = |w: &mut World| {
        let all: Vec<Message> = w.n.all().filter(|m| is_locked(m.room)).copied().collect();
        let mut raw = Buf::new();
        all.iter().map(|m| (w.n.unlocked_record(m, &mut w.disk, &mut raw).unwrap(), parts(raw.get()).2.to_vec()).1).collect::<Vec<_>>()
    };
    let again = |mut w: World| {
        w.disk.power = None;
        *w.n = Node::new();
        w.n.boot(&mut w.disk, 7);
        w.n.hall = true;
        w
    };
    let mut w = casa();
    w.unreachable.insert(2);
    (0..FAVOURS as u32).for_each(|i| assert!(w.overhears(&real(i), 0, false)));
    let start = w.disk.data.clone();
    let mut most = 0;
    for power in 0..400 {
        let mut w = casa();
        w.unreachable.insert(2);
        w.disk.data = start.clone();
        let mut w = again(w);
        w.disk.power = Some(power);
        let kept = w.overhears(&real(99), 0, false);
        let mut w = again(w);
        let left = packets(&mut w);
        assert!(left.len() >= FAVOURS && left.contains(&real(1)) && (!kept || left.contains(&real(99))), "{power}");
        most = most.max(left.len());
    }
    assert_eq!(most, FAVOURS + 1, "the oldest was still there, and the new one already");
    // Two tries, and the app asks for them
    for power in 0..700 {
        let mut w = casa();
        w.unreachable.insert(2);
        assert!(w.overhears(&real(1), 0, false) && w.overhears(&real(2), 0, false));
        w.disk.power = Some(power);
        let q = [&[10, 200, 1, 9, 0, 0, 0, 2, 36, 1][..], &7u32.to_le_bytes()].concat();
        let mut out = Buf::new();
        w.n.ask(&[1; 32], &crate::sync::Question { text: &q, sent: w.now.unix, most: 156 }, w.now, &mut w.disk, &mut out);
        let mut w = again(w);
        assert_eq!(heard(&mut w, 1, 1, 60, (2, 2), &[7]), 0, "{power}");
        let mut left = packets(&mut w);
        left.sort();
        assert_eq!(left, [real(1), real(2)], "{power}");
        assert!(waiting(&mut w, 1).iter().all(|m| (m.3, m.4) == (2, 7)), "{power}");
    }
}

/// The queue comes and goes all the time, and the radio can't wait for the whole chip to be
/// cleaned. That is only for what people could read.
#[test]
fn a_locked_message_goes_without_cleaning_the_chip() {
    let mut w = World::room(World::members(Mem::chip(64)).disk);
    w.unreachable.insert(2);
    assert!(w.overhears(&locked(2, 1, 3, 0x20), 0, false));
    w.dm(1, "Soup at six");
    let (mut node, f) = (Box::new(Node::new()), w.disk.flash.as_mut().unwrap());
    while f.sweep() {}
    assert!(f.open());
    node.boot(f, 7);
    assert!(f.tidy(&mut node));
    *w.n = Node::new();
    assert!(f.open());
    w.n.boot(f, 7);
    let erased = |w: &mut World| w.disk.flash.as_mut().unwrap().chip().erased.iter().sum::<u32>();
    let before = erased(&mut w);
    let of = |w: &World, room: u8| *w.n.all().find(|m| m.room == room).unwrap();
    let one = of(&w, QUEUE_ROOM);
    assert!(w.n.erase(&one, &mut w.disk) && erased(&mut w) == before);
    let post = of(&w, LOBBY);
    assert!(w.n.erase(&post, &mut w.disk) && erased(&mut w) > before);
}

/// A private message on the board goes out at once, also if somebody's radio didn't confirm
/// something else, or somebody made that up. Found by a review: it used to wait for an hour.
#[test]
fn mail_does_not_wait_for_a_locked_message() {
    let mut w = casa();
    w.pass(3 * HOUR);
    for i in 0..20 {
        let mut p = locked(2, 1, 3, 0x20);
        p[30] = i;
        w.rubbish.push(p.clone());
        assert!(w.overhears(&p, 0, false));
        w.pass(HOUR);
        assert!(!w.n.is_here(1) && w.n.failures(1, true) > 0);
        w.dm(1, &format!("M bob dinner number {i}"));
        w.pass(60_000);
        assert!(to(&w, 2).iter().any(|t| t.contains(&format!("dinner number {i}"))));
    }
}

/// A real one after a lot of rubbish: when Bob shows up, he doesn't have to wait for hours.
#[test]
fn whoever_is_here_gets_the_next_one_soon() {
    let mut w = casa();
    w.unreachable.insert(2);
    for i in 0..4 {
        let mut p = locked(2, 1, 3, 0x20);
        p[30] = i;
        w.rubbish.push(p.clone());
        assert!(w.overhears(&p, 0, false));
    }
    let real = locked(2, 1, 2, 0x50);
    assert!(w.overhears(&real, 0, false));
    w.pass(5 * HOUR);
    w.unreachable.clear();
    w.passed.clear();
    w.dm(2, "PING");
    w.pass(10 * 60_000);
    assert_eq!(w.passed.iter().filter(|p| p.2 == real).count(), 1);
    // But not on and on
    let had = w.passed.len();
    w.pass(50 * 60_000);
    assert!(w.passed.len() <= had + 2, "{had} {}", w.passed.len());
}

/// Bob has the room open, so his app gives a sign of life every minute. But his radio doesn't open
/// this message, or heard it already, and says nothing. That used to take all of the airtime: 44
/// tries an hour, day and night. Found by a review.
#[test]
fn an_open_room_is_no_reason_to_try_again_and_again() {
    let mut w = casa();
    has_app(&mut w, 1);
    let one = locked(2, 1, 3, 0x10);
    w.rubbish.push(one.clone());
    assert!(w.overhears(&one, 0, false));
    assert_eq!(heard(&mut w, 1, 1, 5, (1, 3), &[7, 8, 9, 10]), 0);
    w.sent.clear();
    let open = |w: &mut World, minutes: u32| {
        w.passed.clear();
        for _ in 0..minutes {
            w.n.stay(&[2; 32], &mut w.disk);
            w.pass(60_000);
        }
        w.passed.len()
    };
    let first = open(&mut w, 10);
    // He opened the room while the first one was on its way, so that one is one more
    assert!(first == 5 && to(&w, 2).len() == 2, "{first} {:?}", to(&w, 2));
    // Neither do messages that he gets meanwhile change that, nor what he writes
    w.sent.clear();
    let mut hours = 0;
    for hour in 0..5 {
        for i in 0..4 {
            w.dm(1, &format!("Something else {hour} {i}"));
        }
        w.dm(2, &format!("I see {hour}"));
        let more = open(&mut w, 60);
        assert!(more <= 2, "{more} in hour {hour}");
        hours += more;
    }
    assert!(hours >= 4 && !w.sent.iter().any(|s| s.3.contains("contacts")), "{hours}");
    assert_eq!(w.n.introduced.iter().filter(|i| **i > 0).count(), 1);
    // The next one goes at once, also if Alice writes it, and one from Carol, who has no app, when
    // Bob comes back after a while
    let next = locked(2, 1, 3, 0x20);
    assert!(w.overhears(&next, 0, false));
    // Also if his app asks a while later, when the board did all it had to do
    w.pass(30_000);
    assert_eq!(heard(&mut w, 1, 1, 35, (1, 3), &[17, 18, 19, 20]), 0);
    w.passed.clear();
    w.pass(3 * 60_000);
    assert_eq!(w.passed.iter().filter(|p| p.2 == next).count(), 1);
    open(&mut w, 20);
    let hers = locked(2, 3, 3, 0x30);
    assert!(w.overhears(&hers, 0, false));
    w.pass(4 * 60_000);
    w.passed.clear();
    w.pass(2 * 60_000);
    assert!(w.passed.is_empty());
    open(&mut w, 5);
    assert_eq!(w.passed.iter().filter(|p| p.2 == hers).count(), 1);
    // His radio is off for a quarter of an hour, and then it all arrives
    open(&mut w, 20);
    w.rubbish.clear();
    w.unreachable.insert(2);
    let last = locked(2, 1, 3, 0x50);
    assert!(w.overhears(&last, 0, false));
    w.pass(15 * 60_000);
    w.unreachable.clear();
    open(&mut w, 4);
    assert!(w.passed.iter().any(|p| p.2 == last) && w.passed.iter().any(|p| p.2 == one), "{:?}", w.passed.len());
    assert!(!w.n.all().any(|m| is_locked(m.room)) && w.n.failures(1, true) == 0);
    // Both ways, whenever he comes back
    w.rubbish.push(one.clone());
    assert!(w.overhears(&one, 0, false));
    open(&mut w, 30);
    w.pass(10 * 60_000);
    w.turns.clear();
    open(&mut w, 1);
    assert!(w.turns[..2] == [0, 1] && w.passed[1].0 - w.passed[0].0 < 30_000);
    // What no app asked for only goes out every four hours, also if there is something real for
    // somebody else
    has_app(&mut w, 1);
    w.unreachable.insert(3);
    assert!(w.overhears(&locked(3, 1, 3, 0x60), 0, false));
    assert_eq!(heard(&mut w, 1, 2, 5, (1, 3), &[27, 28, 29, 30]), 0);
    open(&mut w, 30);
    open(&mut w, 12 * 60);
    let more = w.passed.iter().filter(|p| p.1 == 2).count();
    assert!((2..=3).contains(&more), "{more}");
    // His app asks for one that his radio heard already: at once
    let mut w = casa();
    has_app(&mut w, 2);
    w.rubbish.push(one.clone());
    assert!(w.overhears(&one, 0, false));
    open(&mut w, 30);
    let id = waiting(&mut w, 2)[0].0;
    w.rubbish.clear();
    open(&mut w, 2);
    assert!(w.passed.is_empty());
    asks(&mut w, 2, &[&[2, 200, 8, 0, 1][..], &id.to_le_bytes()].concat(), 156);
    w.pass(20_000);
    assert_eq!(w.passed.len(), 1);
}

/// Bob's radio is there, but nobody hears that from it. Alice, whom it doesn't know, has our app, and
/// Carol, whom it knows, has the usual one.
#[test]
fn one_that_cannot_be_opened_does_not_stop_the_others() {
    let mut w = casa();
    has_app(&mut w, 1);
    let bad = |i: u8| {
        let mut p = locked(2, 1, 3, 0x10);
        p[30] = i;
        p
    };
    let good = |i: u8| locked(2, 3, 3, 0x20 + 16 * i);
    w.rubbish.push(bad(0));
    assert!(w.overhears(&bad(0), 0, false));
    assert_eq!(heard(&mut w, 1, 1, 5, (1, 3), &[7, 8, 9, 10]), 0);
    let keep = |w: &mut World, minutes: u32| (0..minutes).for_each(|_| {
        w.n.stay(&[2; 32], &mut w.disk);
        w.pass(60_000);
    });
    keep(&mut w, 30);
    // He is there all the time, so there is no other reason to try hers
    assert!(w.overhears(&good(0), 0, false));
    w.passed.clear();
    keep(&mut w, 60);
    assert!(w.passed.iter().any(|p| p.2 == good(0)));
    keep(&mut w, 23 * 60);
    assert!(w.passed.len() < 30, "{}", w.passed.len());
    // Then his radio is off. A message on the board shows that, and later that it's back
    w.unreachable.insert(2);
    w.dm(1, "M bob Dinner is ready");
    w.pass(10 * 60_000);
    assert!(w.overhears(&good(1), 0, false));
    w.pass(40 * 60_000);
    w.unreachable.clear();
    w.passed.clear();
    w.sent.clear();
    while to(&w, 2).is_empty() {
        w.pass(60_000);
        assert!(w.now.ms < 40 * HOUR);
    }
    w.pass(5 * 60_000);
    assert!(w.passed.iter().any(|p| p.2 == good(1)));
    // A lot of rubbish in between: whatever arrives shows that the radio is there
    let mut w = casa();
    w.unreachable.insert(2);
    for i in 0..6 {
        assert!(w.overhears(&bad(i), 0, false) && w.overhears(&good(i), 0, false));
        w.rubbish.push(bad(i));
    }
    w.pass(3 * HOUR);
    w.unreachable.clear();
    w.passed.clear();
    w.pass(90 * 60_000);
    let got = (0..6).filter(|i| w.passed.iter().any(|p| p.2 == good(*i))).count();
    assert_eq!(got, 6);
    // Bob has a second radio, which can't open one of them. That says nothing about the first one
    let mut w = casa();
    has_app(&mut w, 1);
    link(&mut w, 2, 5);
    let (stuck, fine) = (locked(5, 1, 3, 0x10), locked(5, 3, 3, 0x30));
    w.rubbish.push(stuck.clone());
    assert!(w.overhears(&stuck, 0, false));
    assert_eq!(heard(&mut w, 1, 1, 5, (1, 3), &[7, 8, 9, 10]), 0);
    let both = |w: &mut World, minutes: u32| (0..minutes).for_each(|_| {
        w.n.stay(&[2; 32], &mut w.disk);
        w.n.stay(&[5; 32], &mut w.disk);
        w.pass(60_000);
    });
    both(&mut w, 30);
    assert!(w.overhears(&fine, 0, false));
    // It isn't new any more
    w.n.mark(w.n.last_id, TURN, false);
    w.passed.clear();
    both(&mut w, 24 * 60);
    assert!(w.passed.iter().any(|p| p.2 == fine), "{}", w.passed.len());
}

/// Bob's radio can't open one, and what else waits for it goes through at once, without trying that
/// one again after each of them. Found by a review.
#[test]
fn what_was_in_vain_comes_last() {
    let mut w = casa();
    has_app(&mut w, 1);
    let bad = |i: u8| locked(2, 1, 3, 0x10 * i);
    let good = |i: u8| {
        let mut p = locked(2, 3, 3, 0x77);
        p[25] = i;
        p
    };
    w.unreachable.insert(2);
    w.rubbish.push(bad(1));
    assert!(w.overhears(&bad(1), 0, false));
    assert_eq!(heard(&mut w, 1, 1, 5, (1, 3), &[7, 8, 9, 10]), 0);
    (0..15).for_each(|i| assert!(w.overhears(&good(i), 0, false)));
    w.pass(2 * HOUR);
    w.unreachable.clear();
    w.passed.clear();
    w.n.stay(&[2; 32], &mut w.disk);
    w.pass(10 * 60_000);
    let count = |w: &World, p: &[u8]| w.passed.iter().filter(|x| x.2 == p).count();
    assert!((0..15).all(|i| count(&w, &good(i)) == 1) && count(&w, &bad(1)) <= 4, "{}", w.passed.len());
    // Whenever something else for him gets through, that is hardly a reason to try the bad one
    w.passed.clear();
    let open = |w: &mut World, minutes: u32| (0..minutes).for_each(|_| {
        w.n.stay(&[2; 32], &mut w.disk);
        w.pass(60_000);
    });
    has_app(&mut w, 3);
    for i in 20..60 {
        if i == 30 {
            w.passed.clear();
        }
        open(&mut w, 9);
        let one = locked(2, 3, 3, i * 4);
        assert!(w.overhears(&one, 0, false));
        w.n.stay(&[2; 32], &mut w.disk);
        assert_eq!(heard(&mut w, 3, 1, 5, (1, 3), &[i as u32, 8, 9, 10]), 0);
        w.pass(30_000);
        assert_eq!(count(&w, &one), 1, "{i}");
    }
    assert!((1..15).contains(&count(&w, &bad(1))), "{}", count(&w, &bad(1)));
    w.passed.clear();
    open(&mut w, 5 * 60);
    assert!((4..=6).contains(&w.passed.len()), "{}", w.passed.len());
    // He added Alice. As soon as one gets through, so do the others
    for i in 2..7 {
        w.rubbish.push(bad(i));
        assert!(w.overhears(&bad(i), 0, false));
    }
    open(&mut w, 9 * 60);
    let left: Vec<_> = w.n.all().filter(|m| is_locked(m.room)).map(|m| w.n.is_vain(m.id)).collect();
    assert_eq!(left, [true; 6]);
    w.rubbish.clear();
    w.passed.clear();
    open(&mut w, 4 * 60 + 5);
    assert!((1..7).all(|i| count(&w, &bad(i)) == 1) && !w.n.all().any(|m| is_locked(m.room)), "{}", w.passed.len());
    // His app wants the last one of many that his radio can't open. That goes first
    let mut w = casa();
    has_app(&mut w, 2);
    for i in 1..9 {
        w.rubbish.push(bad(i));
        assert!(w.overhears(&bad(i), 0, false));
        w.pass(1000);
    }
    let ids: Vec<u32> = waiting(&mut w, 2).iter().map(|m| m.0).collect();
    for id in [ids[0], ids[5]] {
        w.pass(30 * 60_000);
        w.passed.clear();
        asks(&mut w, 2, &[&[2, 200, 8, 0, 1][..], &id.to_le_bytes()].concat(), 156);
        w.pass(90_000);
        // He still wants the one before too
        let at = ids.iter().rev().position(|i| *i == id).unwrap() as u8;
        assert!(count(&w, &bad(at + 1)) > 0 && w.passed.len() <= 4, "{id}");
    }
    // If it asks again, that one gets its turn like the others
    w.passed.clear();
    for _ in 0..3 {
        w.pass(30 * 60_000);
        asks(&mut w, 2, &[&[2, 200, 8, 0, 1][..], &ids[0].to_le_bytes()].concat(), 156);
    }
    w.pass(5 * 60_000);
    let counts: Vec<_> = (1..9).map(|i| count(&w, &bad(i))).collect();
    assert!(counts.iter().all(|n| (2..=6).contains(n)) && counts.iter().sum::<usize>() <= 28, "{counts:?}");
    // The chip only knows what an older version knows too
    assert!(w.n.all().any(|m| is_locked(m.room) && m.room & UNTRIED == 0));
    let mut new = Mem::default();
    assert!(w.n.compact(&mut w.disk, &mut new, u32::MAX));
    for disk in [w.disk, new] {
        let w = World::room(disk);
        assert!(w.n.all().filter(|m| is_locked(m.room)).count() == 8 && w.n.all().all(|m| !is_locked(m.room) || m.room == on_chip(m.room)));
    }
}

/// What was in vain is still the same message, for everything else that the board does with it.
#[test]
fn what_was_in_vain_is_a_message_like_others() {
    let bad = |i: u8, what: u8| {
        let mut p = locked(2, 1, 3, what);
        p[30] = i;
        p
    };
    let start = |app: bool, how_many: u8| {
        let mut w = casa();
        has_app(&mut w, 1);
        if app {
            has_app(&mut w, 2);
        }
        for i in 0..how_many {
            w.rubbish.push(bad(i, 0x10));
            assert!(w.overhears(&bad(i, 0x10), 0, false));
        }
        for _ in 0..80 * how_many as u32 {
            w.n.stay(&[2; 32], &mut w.disk);
            w.pass(60_000);
        }
        assert!(w.n.all().filter(|m| is_locked(m.room)).count() == how_many as usize && w.n.all().all(|m| !is_locked(m.room) || w.n.is_vain(m.id)));
        assert_eq!(w.n.failures(1, true), STUCK);
        w
    };
    let on_chip = |mut w: World| {
        let mut n = Box::new(Node::new());
        n.boot(&mut w.disk, 7);
        n.all().map(|m| m.room).collect::<Vec<_>>()
    };
    // The app of the sender had a receipt after all
    let mut w = start(true, 1);
    let id = w.n.last_id;
    assert_eq!(asks(&mut w, 1, &[&[11, 1][..], &var(id)].concat(), 156).take(2), [11, 1]);
    assert_eq!(on_chip(w), [QUEUE_ROOM | ON_RADIO]);
    // It only asks now. That's new, so it isn't in vain any more
    let mut w = start(false, 1);
    assert!(w.overhears(&bad(0, 0x10), 0, false));
    w.n.wait(1, true, STUCK, 240);
    assert_eq!((heard_between(&mut w, 1, 1, (3600, 0), (1, 3), &[7, 8]), w.n.failures(1, true)), (7, STUCK), "longer ago");
    let mut w = start(false, 1);
    let ago = w.now.unix - 1_800_000_000;
    assert!(ago > 3600);
    let m = *w.n.all().last().unwrap();
    let mut raw = Buf::new();
    w.n.unlocked_record(&m, &mut w.disk, &mut raw).unwrap();
    assert!(w.n.save_locked(m.room | ASKED_FOR, m.from, m.to, w.now.unix, raw.get(), &mut w.disk) && w.n.erase(&m, &mut w.disk));
    assert!(!w.n.is_vain(w.n.last_id));
    assert_eq!(on_chip(w), [QUEUE_ROOM | ASKED_FOR]);
    // Of several tries, the first and the latest one stay
    let mut w = casa();
    for what in [0x10, 0x11, 0x12, 0x13] {
        assert!(w.overhears(&bad(0, what), 0, false));
        w.n.mark(w.n.last_id, UNTRIED | TURN, false);
    }
    assert_eq!(w.n.all().filter(|m| is_locked(m.room)).count(), 2);
    // No more than so many that nobody asked about
    let mut w = start(false, 3);
    for i in 3..FAVOURS as u8 + 5 {
        assert!(w.overhears(&bad(i, 0x10), 0, false));
        w.n.mark(w.n.last_id, UNTRIED | TURN, false);
    }
    assert_eq!(w.n.all().filter(|m| is_locked(m.room)).count(), FAVOURS);
    // One that his radio has already is no reason to try the others
    let mut w = start(true, 1);
    let other = locked(2, 1, 2, 0x50);
    assert!(w.overhears(&other, 77, true));
    assert_eq!((heard(&mut w, 1, 1, 5, (1, 2), &[77, 78]), w.n.failures(1, true)), (0, STUCK));
    // Nor is one for his other radio
    let mut w = start(false, 1);
    link(&mut w, 2, 5);
    let five = w.n.who(&[5; 32]).unwrap();
    w.unreachable.insert(5);
    w.n.wait(1, true, STUCK, 240);
    w.n.wait(five, true, STUCK, 240);
    assert!(w.overhears(&locked(5, 1, 2, 0x50), 0, false));
    assert_eq!(heard(&mut w, 1, 1, 5, (1, 2), &[87, 88]), 0);
    let for_five = w.n.last_id;
    assert_eq!((w.n.failures(1, true), w.n.failures(five, true)), (STUCK, 0), "nothing else waited for that one");
    // What waits for that one doesn't stop what is for this one
    w.pass(5 * 60_000);
    let mine = locked(2, 3, 2, 0x60);
    assert!(w.n.waits(five, true) && w.overhears(&mine, 0, false));
    w.n.wait(1, true, 0, 0);
    w.n.mark(for_five, UNTRIED | TURN, true);
    w.passed.clear();
    w.pass(10_000);
    assert!(w.passed.iter().any(|p| p.2 == mine));
    // Bob is back, and that says nothing about Carol. If he doesn't get what is on the board, he's gone
    let mut w = start(false, 1);
    let hers = locked(3, 1, 3, 0x40);
    assert!(w.overhears(&hers, 0, false));
    let id = w.n.last_id;
    w.n.mark(id, UNTRIED, false);
    w.n.back(1, &mut w.disk);
    assert!(w.n.is_vain(id) && !w.n.is_vain(id - 1));
    w.n.wait(1, true, STUCK, 240);
    w.n.silent(1, 1, 60, &mut w.disk);
    assert!(w.n.failures(1, true) == SOON && w.n.waits(1, true));
    w.n.lives(1, true, &mut w.disk);
    assert!(w.n.failures(1, true) == BACK && !w.n.waits(1, true));
}

/// Two were in vain, one that an app asked for and one that nobody did. Both get their turn. Found
/// by a review: the second one never did.
#[test]
fn all_that_were_in_vain_take_turns() {
    let mut w = casa();
    has_app(&mut w, 1);
    let all = [locked(2, 3, 3, 0x20), locked(2, 1, 3, 0x30), locked(2, 3, 3, 0x40), locked(2, 1, 3, 0x50)];
    for (i, p) in all.iter().enumerate() {
        w.rubbish.push(p.clone());
        assert!(w.overhears(p, 0, false));
        if p[1] == 1 {
            assert_eq!(heard(&mut w, 1, 1, 5, (1, 3), &[i as u32 + 1, 8, 9, 10]), 0);
        }
    }
    for hours in [10, 24] {
        w.passed.clear();
        for _ in 0..hours * 60 {
            w.n.stay(&[2; 32], &mut w.disk);
            w.pass(60_000);
        }
    }
    let tries: Vec<_> = all.iter().map(|p| w.passed.iter().filter(|x| x.2 == *p).count()).collect();
    assert!(tries.iter().all(|n| (5..=7).contains(n)), "{tries:?}");
}

/// What waits for Carol changes nothing about whose turn it is for Bob. Found by a review: his second
/// message never got a turn, because hers came in between.
#[test]
fn everybody_has_an_order_of_their_own() {
    let mut w = casa();
    has_app(&mut w, 1);
    let bobs = [locked(2, 3, 3, 0x20), locked(2, 3, 3, 0x40), locked(2, 1, 3, 0x70)];
    let hers = [locked(3, 1, 3, 0x30), locked(3, 1, 3, 0x50)];
    for (i, p) in bobs.iter().chain(&hers).enumerate() {
        w.rubbish.push(p.clone());
        assert!(w.overhears(p, 0, false));
        if p[0] == 3 {
            assert_eq!(heard(&mut w, 1, 2, 5, (1, 3), &[i as u32 + 1, 8, 9, 10]), 0);
        }
    }
    let open = |w: &mut World, minutes: u32| (0..minutes).for_each(|_| {
        w.n.stay(&[2; 32], &mut w.disk);
        w.n.stay(&[3; 32], &mut w.disk);
        w.pass(60_000);
    });
    open(&mut w, 10 * 60);
    w.passed.clear();
    open(&mut w, 48 * 60);
    let count = |all: &[Vec<u8>]| all.iter().map(|p| w.passed.iter().filter(|x| x.2 == *p).count()).collect::<Vec<_>>();
    let (his, hers) = (count(&bobs), count(&hers));
    // Nobody asked for his, so that's every four hours
    assert!(his.iter().all(|n| (3..=5).contains(n)) && hers.iter().all(|n| (22..=26).contains(n)), "{his:?} {hers:?}");
}

/// Bob's radio was off, and nobody noticed. It confirms something else, so it's back.
#[test]
fn a_receipt_can_be_the_first_sign_of_life() {
    let mut w = casa();
    let one = locked(2, 1, 3, 0x20);
    w.rubbish.push(one.clone());
    assert!(w.overhears(&one, 0, false));
    for _ in 0..20 {
        w.n.stay(&[2; 32], &mut w.disk);
        w.pass(60_000);
    }
    assert!(w.n.is_vain(w.n.last_id) && w.n.failures(1, true) == STUCK);
    w.rubbish.clear();
    w.passed.clear();
    let mut mails = 0;
    while w.passed.is_empty() {
        w.n.wait(1, true, STUCK, 240);
        w.dm(1, &format!("M bob number {mails}"));
        w.pass(3 * 60_000);
        mails += 1;
        assert!(mails < 40);
    }
    assert!(!w.n.all().any(|m| is_locked(m.room)));
    // If it was there all the time, that is one more try for several of them
    w.rubbish.push(one.clone());
    assert!(w.overhears(&one, 0, false));
    for _ in 0..20 {
        w.n.stay(&[2; 32], &mut w.disk);
        w.pass(60_000);
    }
    w.passed.clear();
    for i in 0..40 {
        w.n.wait(1, true, STUCK, 240);
        w.dm(1, &format!("M bob again {i}"));
        w.pass(3 * 60_000);
    }
    assert!((1..=12).contains(&w.passed.len()), "{}", w.passed.len());
}

/// The app of the recipient wants a message that the radio ignores, so the app of the sender sends a
/// new try. That has to go out, although the first one is still wanted.
#[test]
fn what_is_wanted_goes_first_but_only_once() {
    let mut w = casa();
    has_app(&mut w, 1);
    has_app(&mut w, 2);
    let (old, new) = (locked(2, 1, 3, 0x20), locked(2, 1, 3, 0x60));
    w.rubbish.push(old.clone());
    w.unreachable.insert(2);
    assert!(w.overhears(&old, 0, false));
    assert_eq!(heard(&mut w, 1, 1, 5, (1, 3), &[7, 8, 9, 10]), 0);
    let id = w.n.last_id;
    let want = |w: &mut World, ids: &[u32]| {
        let numbers: Vec<u8> = ids.iter().flat_map(|i| i.to_le_bytes()).collect();
        asks(w, 2, &[&[2, 200, 8, 0, ids.len() as u8][..], &numbers].concat(), 156);
    };
    for there in [true, false] {
        want(&mut w, &[id]);
        if !there {
            // His radio is off again before it went out
            w.n.wait(1, true, 1, 0);
        }
        w.passed.clear();
        w.pass(30_000);
        assert!(w.passed[0].2 == old && w.n.is_vain(id) == there);
    }
    w.unreachable.clear();
    assert!(w.overhears(&new, 0, false));
    assert_eq!(heard(&mut w, 1, 1, 5, (1, 3), &[17, 18, 19, 20]), 0);
    w.passed.clear();
    w.pass(2 * HOUR);
    assert_eq!(w.passed.iter().filter(|p| p.2 == new).count(), 1);
    // One that no app asked for has to wait longer, but not for ever, also if he gives no sign of life
    let hers = locked(2, 3, 3, 0x70);
    w.n.back(1, &mut w.disk);
    w.n.wait(1, true, 1, 0);
    assert!(w.overhears(&hers, 0, false));
    w.passed.clear();
    let mut hours = 0;
    while !w.passed.iter().any(|p| p.2 == hers) {
        w.pass(HOUR);
        hours += 1;
        assert!(hours < 7 * 24);
    }
    // Asking once more writes nothing to the chip, and it goes first again
    let end = w.n.log_end;
    w.passed.clear();
    want(&mut w, &[id]);
    assert_eq!(w.n.log_end, end);
    w.pass(30_000);
    assert!(w.passed[0].2 == old && w.passed.len() == 2);
    // Nothing that is there: no reason to try anything
    w.n.wait(1, true, STUCK, 240);
    w.passed.clear();
    for ids in [&[][..], &[id + 50], &[0]] {
        want(&mut w, ids);
        w.pass(60_000);
        assert!(w.passed.is_empty() && w.n.failures(1, true) == STUCK, "{ids:?}");
    }
}

/// Bob is back every ten minutes, and wants five that his radio can't open. That doesn't stop what it
/// can open. Found by a review.
#[test]
fn what_is_wanted_does_not_stop_the_others() {
    let mut w = casa();
    has_app(&mut w, 1);
    has_app(&mut w, 2);
    let old = |i: u8| {
        let mut p = locked(2, 1, 3, 0x20);
        p[25] = i;
        p
    };
    w.unreachable.insert(2);
    for i in 0..5 {
        w.rubbish.push(old(i));
        assert!(w.overhears(&old(i), 0, false));
        assert_eq!(heard(&mut w, 1, 1, 5, (1, 3), &[i as u32 + 1, 8, 9, 10]), 0);
    }
    let numbers: Vec<u8> = waiting(&mut w, 2).iter().flat_map(|m| m.0.to_le_bytes()).collect();
    asks(&mut w, 2, &[&[2, 200, 8, 0, 5][..], &numbers].concat(), 156);
    w.pass(HOUR);
    let new = locked(2, 1, 3, 0x70);
    assert!(w.overhears(&new, 0, false));
    assert_eq!(heard(&mut w, 1, 1, 5, (1, 3), &[17, 18, 19, 20]), 0);
    w.pass(HOUR);
    w.unreachable.clear();
    w.passed.clear();
    for _ in 0..2 {
        w.n.stay(&[2; 32], &mut w.disk);
        w.pass(10 * 60_000);
    }
    assert_eq!(w.passed.iter().filter(|p| p.2 == new).count(), 1, "one more round at most");
    // There is only one queue
    for q in [[2, 128, 0, 0], [2, 201, 0, 0], [2, 255, 8, 0]] {
        assert_eq!(asks(&mut w, 2, &q, 156).take(1), [0xFF], "{q:?}");
    }
    for room in [128, 201, 208] {
        let question = [&[10, room, 1, 100, 0, 0, 0, 5, 52, 4][..], &[0; 16]].concat();
        assert_eq!(asks(&mut w, 1, &question, 156).take(2), [10, 4], "{room}");
    }
    // Nobody reads what is deleted
    let m = *w.n.all().find(|m| is_locked(m.room)).unwrap();
    assert!(w.n.radio_of(&m, &mut w.disk) == Some(1));
    let other = Message { id: m.id + 1, ..m };
    assert!(w.n.radio_of(&other, &mut w.disk).is_none(), "something else is there, and that stays so");
    w.n.drop_message(m.id);
    let gone = *w.n.messages.iter().find(|x| x.id == m.id).unwrap();
    assert!(gone.from == NOBODY && w.n.radio_of(&gone, &mut w.disk).is_none());
}

/// His app wants the same six every hour, and his radio can't open the first five. The last one gets
/// its turn too. Found by a review.
#[test]
fn asking_for_the_same_ones_again_changes_no_order() {
    let mut w = casa();
    has_app(&mut w, 2);
    let one = |i: u8| {
        let mut p = locked(2, 1, 3, 0x20);
        p[25] = i;
        p
    };
    w.unreachable.insert(2);
    for i in 0..6 {
        w.rubbish.extend((i < 5).then(|| one(i)));
        assert!(w.overhears(&one(i), 0, false));
    }
    w.unreachable.clear();
    let numbers: Vec<u8> = waiting(&mut w, 2).iter().flat_map(|m| m.0.to_le_bytes()).collect();
    let mut hours = 0;
    w.passed.clear();
    while !w.passed.iter().any(|p| p.2 == one(5)) {
        // He gives no other sign of life
        w.n.here[1] = w.n.minute + HERE + 1;
        asks(&mut w, 2, &[&[2, 200, 8, 0, 6][..], &numbers].concat(), 156);
        w.pass(HOUR);
        hours += 1;
        assert!(hours <= 2);
    }
    // The same if his other radio asks for them
    let mut x = casa();
    link(&mut x, 2, 5);
    has_app(&mut x, 5);
    for i in 0..6 {
        x.rubbish.extend((i < 5).then(|| one(i)));
        x.n.wait(1, true, 1, 200);
        assert!(x.overhears(&one(i), 0, false));
    }
    let ids: Vec<u8> = waiting(&mut x, 5).iter().flat_map(|m| m.0.to_le_bytes()).collect();
    x.passed.clear();
    for hour in 0..3 {
        x.n.wait(1, true, STUCK, 240);
        asks(&mut x, 5, &[&[2, 200, 8, 0, 6][..], &ids].concat(), 156);
        x.pass(HOUR);
        assert!(hour < 2 || x.passed.iter().any(|p| p.2 == one(5)), "{hour}");
    }
    // And so does a new one
    let new = one(6);
    w.rubbish.push(new.clone());
    assert!(w.overhears(&new, 0, false));
    let numbers: Vec<u8> = waiting(&mut w, 2).iter().flat_map(|m| m.0.to_le_bytes()).collect();
    w.passed.clear();
    for _ in 0..2 {
        w.n.here[1] = w.n.minute + HERE + 1;
        asks(&mut w, 2, &[&[2, 200, 8, 0, 6][..], &numbers].concat(), 156);
        w.pass(HOUR);
    }
    assert!(w.passed.iter().any(|p| p.2 == new));
    // Tidying up changes nothing either
    let before: Vec<_> = w.n.all().map(|m| (m.id, m.room)).collect();
    assert!(before.iter().any(|m| m.1 & UNTRIED == 0) && before.iter().any(|m| m.1 & TURN == 0));
    let mut new = Mem::default();
    assert!(w.n.compact(&mut w.disk, &mut new, u32::MAX));
    assert_eq!(w.n.all().map(|m| (m.id, m.room)).collect::<Vec<_>>(), before);
}

/// His radio confirms a message every minute, and he writes something himself now and then. So it was
/// there all the time, and what it can't open isn't tried again each time. Found by a review.
#[test]
fn a_receipt_is_a_sign_of_life_too() {
    let mut w = casa();
    let one = locked(2, 1, 3, 0x20);
    w.rubbish.push(one.clone());
    assert!(w.overhears(&one, 0, false));
    for receipts in [true, false] {
        let mut bursts = 0;
        for i in 0..60 {
            w.passed.clear();
            if i % 6 == 0 {
                w.dm(2, "PING");
            }
            if receipts {
                w.dm(1, &format!("M bob number {i}"));
            }
            w.pass(60_000);
            bursts += (i > 10 && w.passed.len() > 1) as u32;
        }
        assert!(if receipts { bursts <= 1 } else { bursts >= 3 }, "{receipts} {bursts}");
    }
    // It was off, and its first sign of life is a receipt. Then he opens the room
    let id = w.n.all().find(|m| is_locked(m.room)).unwrap().id;
    for minutes in [3, 5, 60, 300] {
        w.pass(12 * HOUR);
        w.n.stay(&[2; 32], &mut w.disk);
        w.n.mark(id, UNTRIED, false);
        w.pass(minutes * 60_000);
        for _ in 0..3 {
            w.n.sign(1, true);
            w.pass(2 * 60_000);
        }
        w.n.wait(1, true, STUCK, 240);
        w.n.stay(&[2; 32], &mut w.disk);
        assert_eq!(w.n.failures(1, true), if minutes < 5 { STUCK } else { BACK }, "{minutes}");
        // But only once
        w.n.wait(1, true, STUCK, 240);
        w.n.mark(id, UNTRIED, false);
        w.n.stay(&[2; 32], &mut w.disk);
        assert_eq!(w.n.failures(1, true), STUCK);
    }
    // If the receipt is a reason to try again already, opening the room isn't another one
    w.pass(HOUR);
    w.n.wait(1, true, 5, 240);
    let (first, back) = w.n.sign(1, true);
    assert!(first && back);
    w.n.lives(1, first, &mut w.disk);
    assert_eq!((w.n.failures(1, true), w.n.quiet[1]), (BACK, 0));
    w.n.wait(1, true, STUCK, 240);
    w.n.mark(id, UNTRIED, false);
    w.n.stay(&[2; 32], &mut w.disk);
    assert_eq!(w.n.failures(1, true), STUCK);
    // And such a receipt counts as a sign of life for everything else
    w.pass(5 * HOUR);
    w.n.sign(1, true);
    assert_eq!(w.n.quiet[1], RETURNED);
    w.pass(31 * 60_000);
    assert_eq!(w.n.quiet[1], RETURNED + 31);
    w.pass(5 * HOUR);
    assert_eq!(w.n.quiet[1], 255);
}

/// What nobody asked about gets its turn by chance, and which way it goes is another chance. Found by
/// a review: some only ever got the same way.
#[test]
fn chances_have_nothing_to_do_with_each_other() {
    let mut n = Box::new(Node::new());
    let mut ways = [[0u32; 2]; 2];
    for seed in 0..50 {
        n.seed = seed;
        for id in (1u32..2000).step_by(37) {
            let mut had = [0; 2];
            for minute in (0..60 * 61).step_by(61) {
                n.minute = minute;
                let way = n.chance(id) & 1;
                for (what, by_chance) in [(0, n.one_in_eight(0)), (1, n.one_in_eight(id))] {
                    if by_chance {
                        ways[what][way as usize] += 1;
                        had[what] |= 1 << way;
                    }
                }
            }
            assert!(had != [0, 0]);
        }
    }
    // With one try an hour, hardly any message goes the same way eight times
    let mut same = 0;
    for i in 0..4000u32 {
        n.seed = i.wrapping_mul(0x9E37_79B1);
        let mut way = |hour: u32| {
            n.minute = 60 * hour + i % 60;
            n.chance(415) & 1
        };
        let first = way(0);
        same += (1..8).all(|h| way(h) == first) as u32;
    }
    assert!((10..60).contains(&same), "{same}");
    for [a, b] in ways {
        // One in eight of 60 times for 50 seeds and 55 messages, half of them each way
        assert!((18_000..24_000).contains(&(a + b)) && a.abs_diff(b) < 1500, "{ways:?}");
    }
}

/// His app always wants the same four, which his radio can't open. That doesn't stop a fifth one, which
/// nobody asked for. Found by a review.
#[test]
fn always_the_same_four_do_not_stop_the_fifth() {
    let mut w = casa();
    has_app(&mut w, 2);
    let bad = |i: u8| {
        let mut p = locked(2, 1, 3, 0x20);
        p[25] = i;
        p
    };
    for i in 0..4 {
        w.rubbish.push(bad(i));
        assert!(w.overhears(&bad(i), 0, false));
    }
    let numbers: Vec<u8> = waiting(&mut w, 2).iter().flat_map(|m| m.0.to_le_bytes()).collect();
    let ask = |w: &mut World, numbers: &[u8]| {
        // No other sign of life, and no return after a silence
        (w.n.here[1], w.n.quiet[1]) = (w.n.minute + HERE + 1, 0);
        asks(w, 2, &[&[2, 200, 8, 0, numbers.len() as u8 / 4][..], numbers].concat(), 156);
    };
    for _ in 0..3 {
        ask(&mut w, &numbers);
        w.pass(HOUR);
    }
    let good = locked(2, 3, 3, 0x70);
    assert!(w.overhears(&good, 0, false));
    w.passed.clear();
    ask(&mut w, &numbers);
    w.pass(HOUR / 2);
    assert_eq!(w.passed.iter().filter(|p| p.2 == good).count(), 1);
    // Also if the apps of those who wrote the four asked for them too. Only by chance then
    let mut x = casa();
    has_app(&mut x, 1);
    has_app(&mut x, 2);
    for i in 0..4 {
        x.rubbish.push(bad(i));
        assert!(x.overhears(&bad(i), 0, false));
        assert_eq!(heard(&mut x, 1, 1, 5, (1, 3), &[i as u32 + 1, 8, 9, 10]), 0);
    }
    // They have other numbers now
    let numbers: Vec<u8> = waiting(&mut x, 2).iter().flat_map(|m| m.0.to_le_bytes()).collect();
    assert_eq!(numbers.len(), 16);
    ask(&mut x, &numbers);
    x.pass(HOUR);
    assert!(x.overhears(&good, 0, false));
    let mut hours = 0;
    while !x.passed.iter().any(|p| p.2 == good) {
        ask(&mut x, &numbers);
        x.pass(HOUR);
        hours += 1;
        assert!(hours < 24);
    }
    // What he wants again goes out right after what is new, not an hour later
    let mut x = casa();
    has_app(&mut x, 2);
    x.rubbish.push(bad(0));
    assert!(x.overhears(&bad(0), 0, false));
    let id = x.n.last_id;
    ask(&mut x, &id.to_le_bytes());
    x.pass(HOUR / 2);
    assert!(x.n.is_vain(id));
    x.n.wait(1, true, STUCK, 240);
    assert!(x.overhears(&good, 0, false));
    x.rubbish.clear();
    x.passed.clear();
    ask(&mut x, &id.to_le_bytes());
    x.pass(5 * 60_000);
    assert_eq!(x.passed.iter().map(|p| &p.2).collect::<Vec<_>>(), [&good, &bad(0)]);
    // One that he didn't want before goes first, although it had its turn and another one didn't
    let (had, new) = (locked(2, 3, 3, 0x40), locked(2, 3, 3, 0x50));
    w.rubbish.extend([had.clone(), new.clone()]);
    assert!(w.overhears(&had, 0, false));
    let id = w.n.last_id;
    w.n.mark(id, UNTRIED | TURN, false);
    assert!(w.overhears(&new, 0, false));
    w.passed.clear();
    ask(&mut w, &id.to_le_bytes());
    w.pass(5_000);
    assert_eq!(w.passed[0].2, had);
    // All five had their turn while his radio was off, and then it can take the fifth
    let mut x = casa();
    has_app(&mut x, 2);
    x.unreachable.insert(2);
    for p in [bad(0), bad(1), bad(2), bad(3), good.clone()] {
        assert!(x.overhears(&p, 0, false));
        x.n.mark(x.n.last_id, TURN, false);
    }
    x.rubbish.extend((0..4).map(bad));
    ask(&mut x, &numbers);
    x.n.all().filter(|m| m.room & TURN > 0).map(|m| m.id).collect::<Vec<_>>().iter().for_each(|i| x.n.mark(*i, TURN, false));
    x.unreachable.clear();
    let mut hours = 0;
    while !x.passed.iter().any(|p| p.2 == good) {
        ask(&mut x, &numbers);
        x.pass(HOUR);
        hours += 1;
        assert!(hours <= 3);
    }
    // A new round of one kind changes nothing for another kind
    let mut w = casa();
    let all: Vec<_> = (1..5).map(|i| locked(2, 3, 3, 0x10 * i)).collect();
    w.rubbish.extend(all.clone());
    w.n.wait(1, true, BACK - 1, 200);
    for (i, p) in all.iter().enumerate() {
        assert!(w.overhears(p, 0, false));
        w.n.mark(w.n.last_id, TURN | if i < 2 { UNTRIED } else { 0 }, i == 1);
    }
    let turns = |w: &World| w.n.all().map(|m| (m.room & UNTRIED > 0, m.room & TURN > 0)).collect::<Vec<_>>();
    assert_eq!(turns(&w), [(false, false), (true, true), (true, false), (true, false)]);
    w.n.mark(w.n.last_id - 2, TURN, false);
    w.n.wait(1, true, 1, 0);
    w.n.hand_on(&mut w.disk);
    assert_eq!(turns(&w), [(false, false), (true, false), (true, true), (true, true)]);
}

/// How long somebody was away counts, also if it was very long. And many receipts in a minute are one
/// sign of life. Found by a review.
#[test]
fn signs_of_life_are_counted_right() {
    let mut w = casa();
    let one = locked(2, 1, 3, 0x20);
    w.rubbish.push(one.clone());
    assert!(w.overhears(&one, 0, false));
    let open = |w: &mut World, minutes: u32| (0..minutes).for_each(|_| {
        w.n.stay(&[2; 32], &mut w.disk);
        w.pass(60_000);
    });
    open(&mut w, 20);
    // The last sign of life was a minute before that
    for away in [3, 4, 200, 255, 256, 258, 512, 3000] {
        w.pass(away * 60_000);
        w.n.wait(1, true, STUCK, 240);
        w.n.stay(&[2; 32], &mut w.disk);
        assert_eq!(w.n.failures(1, true), if away < 4 { STUCK } else { BACK }, "{away}");
        w.n.wait(1, true, STUCK, 240);
        w.pass(60_000);
    }
    // Also if the clock jumps, because the radio slept or did something else
    for jump in [3, 4, 10, 255, 256, 257, 100_000] {
        w.n.stay(&[2; 32], &mut w.disk);
        w.n.wait(1, true, STUCK, 240);
        w.now.ms += jump * 60_000;
        w.now.unix += jump as u32 * 60;
        w.n.tick(w.now, true, &mut w.disk, &mut Buf::new());
        assert_eq!(w.n.quiet[1] as u64, jump.min(127));
    }
    // Two silences are one longer one
    w.n.stay(&[2; 32], &mut w.disk);
    for quiet in [100, 127, 127] {
        w.now.ms += 100 * 60_000;
        w.n.tick(w.now, true, &mut w.disk, &mut Buf::new());
        assert_eq!(w.n.quiet[1], quiet);
    }
    // Two receipts in a minute are one, also after a silence
    assert_eq!((w.n.sign(1, true), w.n.sign(1, true), w.n.sign(1, false)), ((true, true), (false, true), (false, true)));
    assert_eq!(w.n.quiet[1], 0, "after that it is there, and doesn't come back a second time");
    // It only had a receipt after a silence, so it is there, and not gone for hours
    for (quiet, gone) in [(RETURNED, false), (RETURNED | 30, false), (31, true), (RETURNED | 31, true)] {
        let mut w = casa();
        w.unreachable.insert(2);
        assert!(w.overhears(&locked(2, 1, 3, 0x20), 0, false));
        let id = w.n.last_id;
        w.n.wait(1, true, BACK, 0);
        while w.n.next() {}
        w.n.waiting = 0;
        assert!(w.n.hand_on(&mut w.disk));
        (w.n.tries, w.n.both, w.n.went) = (1, true, true);
        w.n.quiet[1] = quiet;
        w.n.missed(&mut w.disk);
        assert_eq!((w.n.is_vain(id), w.n.failures(1, true) < BACK), (!gone, gone), "{quiet}");
    }
    // With something new for him, the first sign of life in a minute is a reason to try again by
    // chance. The next ones aren't
    for i in 0..5 {
        let mut p = locked(2, 1, 3, 0x60);
        p[25] = i;
        w.rubbish.push(p.clone());
        assert!(w.overhears(&p, 0, false));
    }
    w.n.wait(1, false, 1, 240);
    let mut woken = 0;
    for _ in 0..80 {
        w.pass(60_000);
        w.n.wait(1, false, 1, 240);
        for first in [true, false] {
            w.n.wait(1, true, STUCK, 240);
            let (new, _) = w.n.sign(1, false);
            w.n.lives(1, new, &mut w.disk);
            w.n.wait(1, false, 1, 240);
            let now = w.n.failures(1, true) == BACK;
            assert!(first || !now);
            woken += now as u32;
        }
        w.n.wait(1, true, STUCK, 240);
    }
    assert!((3..=22).contains(&woken), "{woken}");
    w.n.wait(1, false, 0, 0);
    while w.n.all().any(|m| is_locked(m.room) && m.room & UNTRIED > 0) {
        open(&mut w, 1);
    }
    // A minute in which a receipt is a reason to try again
    while !w.n.one_in_eight(1) {
        open(&mut w, 1);
    }
    w.n.wait(1, true, STUCK, 240);
    w.passed.clear();
    let minute = w.n.minute;
    for _ in 0..8 {
        w.dm(2, "PING");
    }
    assert!(w.n.minute == minute || w.n.minute == minute + 1);
    assert!(w.passed.len() <= 1 + (w.n.minute > minute) as usize, "{}", w.passed.len());
    // Something new comes for him while he is there, and nobody asks about any of them. It takes
    // some minutes, not hours
    let mut minutes = 0;
    for what in [0x30, 0x40, 0x50] {
        w.n.wait(1, true, STUCK, 240);
        let new = locked(2, 3, 3, what);
        assert!(w.overhears(&new, 0, false));
        w.passed.clear();
        while !w.passed.iter().any(|p| p.2 == new) {
            open(&mut w, 1);
            minutes += 1;
            assert!(minutes < 90);
        }
    }
}

/// There is only airtime for one of them each time. All radios get their turn, not always the ones with
/// the oldest messages. Found by a review.
#[test]
fn all_radios_get_their_turn() {
    let mut w = casa();
    for (to, from) in [(2, 1), (2, 1), (2, 3), (3, 1), (1, 3)] {
        w.unreachable.insert(to);
        assert!(w.overhears(&locked(to, from, 3, 0x10 * w.n.last_id as u8), 0, false));
    }
    let mut order = vec![];
    for _ in 0..9 {
        for u in 0..3 {
            w.n.wait(u, true, 1, 0);
        }
        let (read, before) = (w.disk.read, w.n.all().copied().collect::<Vec<_>>());
        assert!(w.n.hand_on(&mut w.disk));
        order.push(w.n.handed);
        // Nothing changes for the others, and each of the five is read twice at most
        assert!(w.n.all().zip(&before).all(|(m, b)| m.to == w.n.handed || m.room == b.room));
        assert!((w.disk.read - read) / 260 <= 10);
        while w.n.next() {}
    }
    assert_eq!(order, [1, 2, 0, 1, 2, 0, 1, 2, 0]);
    // Guests only while they are here, and nobody who was banned
    for (level, minutes, goes) in [(MEMBER, 0, false), (MEMBER, 9, true), (BANNED, 9, false), (MEMBER, 9, true)] {
        w.n.wait(0, true, 1, 60);
        w.n.wait(1, true, 1, 60);
        w.n.wait(2, true, 1, 0);
        (w.n.users[2].level, w.n.here[2]) = (level, if minutes > 0 { w.n.minute + minutes } else { 0 });
        assert_eq!(w.n.hand_on(&mut w.disk), goes, "{level} {minutes}");
        while w.n.next() {}
    }
    (0..3).for_each(|u| w.n.wait(u, true, 1, 0));
    // Whoever has to wait is left out, and so are those for whom nothing waits
    w.n.wait(2, true, 1, 10);
    w.n.wait(0, false, 1, 10);
    for _ in 0..2 {
        assert!(w.n.hand_on(&mut w.disk) && w.n.handed == 1);
        while w.n.next() {}
    }
    w.n.wait(1, true, 1, 10);
    assert!(!w.n.hand_on(&mut w.disk));
}

/// Bob's radio was there and couldn't open one that Alice's app asked about. Then it is off for days:
/// that is every four hours after a while, not every hour. Found by a review.
#[test]
fn who_was_there_and_left_is_tried_less_often() {
    let mut w = casa();
    has_app(&mut w, 1);
    let one = locked(2, 1, 3, 0x20);
    w.rubbish.push(one.clone());
    assert!(w.overhears(&one, 0, false));
    assert_eq!(heard(&mut w, 1, 1, 5, (1, 3), &[1, 2, 3, 4]), 0);
    let open = |w: &mut World, minutes: u32| (0..minutes).for_each(|_| {
        w.n.stay(&[2; 32], &mut w.disk);
        w.pass(60_000);
    });
    open(&mut w, 30);
    assert_eq!(w.n.failures(1, true), STUCK);
    // As long as it is there, every hour
    w.passed.clear();
    open(&mut w, 24 * 60);
    assert!((22..=26).contains(&w.passed.len()), "{}", w.passed.len());
    w.pass(12 * HOUR);
    w.passed.clear();
    w.pass(48 * HOUR);
    assert!((10..=26).contains(&w.passed.len()), "{}", w.passed.len());
    // And at once when it is back
    w.rubbish.clear();
    w.passed.clear();
    w.n.stay(&[2; 32], &mut w.disk);
    w.pass(10_000);
    assert_eq!(w.passed.len(), 1);
}

/// One was in vain while Bob's radio was there. Then it goes, and another one comes that it can't open
/// either. Both get their turn while nobody knows that it's back. Found by a review.
#[test]
fn what_was_in_vain_is_not_forgotten_when_the_radio_goes() {
    for noticed in [false, true] {
        let mut w = casa();
        let (old, new) = (locked(2, 1, 3, 0x20), locked(2, 1, 3, 0x40));
        w.rubbish.extend([old.clone(), new.clone()]);
        assert!(w.overhears(&old, 0, false));
        for _ in 0..30 {
            w.n.stay(&[2; 32], &mut w.disk);
            w.pass(60_000);
        }
        assert!(w.n.is_vain(w.n.last_id));
        w.unreachable.insert(2);
        if noticed {
            // Something else isn't confirmed, and he reads it somewhere else then
            w.dm(1, "M bob hello");
            w.pass(10 * 60_000);
            w.n.drop_message(w.n.last_id);
        } else {
            w.pass(5 * HOUR);
        }
        assert!(w.n.failures(1, true) < BACK);
        assert!(w.overhears(&new, 0, false));
        w.pass(8 * HOUR);
        // His radio can open the old one now, but doesn't say anything
        w.unreachable.clear();
        w.rubbish.retain(|p| *p == new);
        w.passed.clear();
        let mut hours = 0;
        while !w.passed.iter().any(|p| p.2 == old) {
            w.pass(HOUR);
            hours += 1;
            assert!(hours <= 24, "{noticed}");
        }
    }
}

/// Five that his app wanted before get their turn again. The sixth one, which it wants for the first
/// time, still goes before them. Found by a review.
#[test]
fn what_is_new_goes_before_what_was_wanted_again() {
    let mut w = casa();
    has_app(&mut w, 2);
    w.unreachable.insert(2);
    let one = |i: u8| {
        let mut p = locked(2, 1, 3, 0x20);
        p[25] = i;
        p
    };
    let ask = |w: &mut World, ids: &[u32]| {
        let numbers: Vec<u8> = ids.iter().flat_map(|i| i.to_le_bytes()).collect();
        asks(w, 2, &[&[2, 200, 8, 0, ids.len() as u8][..], &numbers].concat(), 156);
    };
    let mut ids = vec![];
    for i in 0..6 {
        assert!(w.overhears(&one(i), 0, false));
        ids.push(w.n.last_id);
    }
    ask(&mut w, &ids[..5]);
    w.pass(6 * HOUR);
    assert_eq!(w.n.wanted, [0; 8]);
    ids[..5].iter().for_each(|i| w.n.mark(*i, TURN, true));
    w.passed.clear();
    ask(&mut w, &ids);
    w.pass(5_000);
    assert_eq!(w.passed[0].2, one(5));
    // Also if her app says then that it was from her, and it gets another number
    let mut x = casa();
    has_app(&mut x, 1);
    has_app(&mut x, 2);
    x.unreachable.insert(2);
    for i in 0..3 {
        assert!(x.overhears(&locked(2, 1, 3 + i, 0x20), 0, false));
        assert_eq!(heard(&mut x, 1, 1, 5, (1, 3 + i as u8), &[i as u32 + 1, 8, 9, 10]), 0);
        x.pass(60_000);
    }
    x.pass(6 * HOUR);
    let mine = locked(2, 1, 7, 0x20);
    assert!(x.overhears(&mine, 0, false));
    let id = x.n.last_id;
    x.n.wait(1, false, 1, 1);
    ask(&mut x, &[id]);
    x.n.wait(1, false, 1, 1);
    assert_eq!(heard(&mut x, 1, 1, 5, (1, 7), &[77, 8, 9, 10]), 0);
    assert!(x.n.last_id > id && x.n.wanted.contains(&x.n.last_id) && !x.n.wanted.contains(&id));
    x.passed.clear();
    x.pass(70_000);
    assert_eq!(x.passed[0].2, mine);
    // Also if it was on his radio once. And more of them than the board keeps in mind do no harm
    w.pass(6 * HOUR);
    for id in [ids[3], ids[4]] {
        w.n.on_radio(id, true, &mut w.disk);
    }
    w.passed.clear();
    ask(&mut w, &[ids[4]]);
    w.pass(5_000);
    assert_eq!(w.passed[0].2, one(4));
    for i in 6..18 {
        assert!(w.overhears(&one(i), 0, false));
        ids.push(w.n.last_id);
    }
    ask(&mut w, &ids[6..]);
    assert!(ids[10..].iter().all(|i| w.n.wanted.contains(i)));
}

/// A message is on its way to a radio that is off, on one of the two ways by chance. Then the radio
/// comes back: both ways count again, and it isn't in vain. Found by a review.
#[test]
fn coming_back_while_one_is_on_its_way() {
    let mut ways = [false; 2];
    for seed in 0..12 {
        let mut w = casa();
        w.n.seed = seed;
        let one = locked(2, 1, 3, 0x20);
        w.unreachable.insert(2);
        assert!(w.overhears(&one, 0, false));
        let id = w.n.last_id;
        w.pass(3 * HOUR);
        assert!((2..BACK).contains(&w.n.failures(1, true)));
        w.n.wait(1, true, 5, 0);
        w.n.fresh = true;
        w.passed.clear();
        w.turns.clear();
        while w.passed.is_empty() {
            w.pass(500);
        }
        ways[w.turns[0] as usize] = true;
        assert!(w.n.in_air);
        w.n.stay(&[2; 32], &mut w.disk);
        w.passed.clear();
        w.turns.clear();
        while w.passed.len() < 2 {
            w.pass(500);
            assert!(w.n.failures(1, true) == BACK && !w.n.is_vain(id));
        }
        // He really got neither. Only then it was in vain
        assert_eq!(w.turns, [0, 1]);
        w.pass(60_000);
        assert!(w.n.is_vain(id) && w.passed.len() == 2);
    }
    assert_eq!(ways, [true; 2]);
}

/// Two were in vain. His app asks for the first one again every hour, and never for the second one,
/// which his radio can open by now. He has the room open all the time. Found by a review.
#[test]
fn asking_for_one_does_not_stop_another_one() {
    let mut w = casa();
    has_app(&mut w, 2);
    let (one, two) = (locked(2, 1, 3, 0x20), locked(2, 1, 3, 0x40));
    w.rubbish.extend([one.clone(), two.clone()]);
    assert!(w.overhears(&one, 0, false));
    let id = w.n.last_id;
    assert!(w.overhears(&two, 0, false));
    let open = |w: &mut World, minutes: u32| (0..minutes).for_each(|_| {
        w.n.stay(&[2; 32], &mut w.disk);
        w.pass(60_000);
    });
    open(&mut w, 60);
    assert!(w.n.is_vain(id) && w.n.is_vain(id + 1));
    w.rubbish.retain(|p| *p == one);
    w.passed.clear();
    let mut hours = 0;
    while !w.passed.iter().any(|p| p.2 == two) {
        asks(&mut w, 2, &[&[2, 200, 8, 0, 1][..], &id.to_le_bytes()].concat(), 156);
        open(&mut w, 60);
        hours += 1;
        assert!(hours <= 36);
    }
    // That is no reason to send everything all the time
    for i in 5..10 {
        w.rubbish.push(locked(2, 1, 3, 0x10 * i));
        assert!(w.overhears(&locked(2, 1, 3, 0x10 * i), 0, false));
    }
    open(&mut w, 60);
    w.passed.clear();
    for _ in 0..24 {
        asks(&mut w, 2, &[&[2, 200, 8, 0, 1][..], &id.to_le_bytes()].concat(), 156);
        open(&mut w, 60);
    }
    // With all of them each time it would be 288
    assert!((48..150).contains(&w.passed.len()), "{}", w.passed.len());
}

/// His app asks for one again each time that it is on its way, and his radio can't open it. That is no
/// reason to go before one that never had its turn. And one that waits for his other radio keeps its
/// place while there are free ones. Found by a review.
#[test]
fn asking_at_the_right_moment_gives_no_turn() {
    let mut w = casa();
    has_app(&mut w, 2);
    let (old, new) = (locked(2, 1, 3, 0x20), locked(2, 1, 3, 0x40));
    w.rubbish.push(old.clone());
    assert!(w.overhears(&old, 0, false));
    let id = w.n.last_id;
    let ask = |w: &mut World| {
        asks(w, 2, &[&[2, 200, 8, 0, 1][..], &id.to_le_bytes()].concat(), 156);
    };
    ask(&mut w);
    w.pass(HOUR);
    w.n.wait(1, true, BACK, 0);
    w.n.mark(id, UNTRIED, true);
    w.n.fresh = true;
    while !w.n.in_air {
        w.pass(500);
    }
    assert!(w.overhears(&new, 0, false));
    w.passed.clear();
    ask(&mut w);
    while w.passed.is_empty() {
        w.pass(500);
    }
    assert_eq!(w.passed[0].2, new);
    // Places
    let mut w = casa();
    w.unreachable.insert(2);
    let mut ids = vec![];
    for i in 0..12 {
        let mut p = locked(2, 1, 3, 0x20);
        p[25] = i;
        assert!(w.overhears(&p, 0, false));
        ids.push(*w.n.numbered(w.n.last_id).unwrap());
    }
    w.n.wants(1, &ids[0], &mut w.disk);
    for m in &ids[1..9] {
        w.n.wants(1, m, &mut w.disk);
        assert!(w.n.wanted.contains(&ids[0].id) && w.n.wanted.contains(&m.id));
        w.n.wanted.iter_mut().filter(|x| **x == m.id).for_each(|x| *x = 0);
    }
    for m in &ids[1..8] {
        w.n.wants(1, m, &mut w.disk);
    }
    assert!(w.n.wanted.iter().all(|i| *i > 0) && w.n.wanted.contains(&ids[0].id));
    // One is on his radio by now, and one was deleted. Those need no place any more
    let mut x = casa();
    has_app(&mut x, 2);
    x.unreachable.insert(2);
    let mut some = vec![];
    for i in 0..10 {
        let mut p = locked(2, 1, 3, 0x20);
        p[25] = i;
        assert!(x.overhears(&p, 0, false));
        some.push(*x.n.numbered(x.n.last_id).unwrap());
    }
    for m in &some[..8] {
        x.n.wants(1, m, &mut x.disk);
    }
    assert!(x.n.on_radio(some[3].id, true, &mut x.disk) && x.n.erase(&some[5], &mut x.disk));
    for m in &some[8..] {
        x.n.wants(1, m, &mut x.disk);
    }
    assert!([0, 1, 2, 4, 6, 7, 8, 9].iter().all(|i| x.n.wanted.contains(&some[*i as usize].id)));
    // Then the oldest ones make room, one after the other. Also if a place got free in between
    for (i, m) in ids[8..].iter().enumerate() {
        if i == 2 {
            w.n.wanted.iter_mut().filter(|x| **x == ids[2].id).for_each(|x| *x = 0);
        }
        w.n.wants(1, m, &mut w.disk);
    }
    let left: Vec<_> = [3, 4, 5, 6, 7, 8, 9, 10, 11].iter().map(|i| ids[*i as usize].id).collect();
    assert_eq!(w.n.wanted.to_vec(), left[1..], "{left:?}");
}

/// One that was in vain goes one way, by chance. Meanwhile it isn't in vain any more, because the app
/// asks for something else. That changes nothing for this try: it doesn't go the same way twice.
/// Found by a review.
#[test]
fn the_ways_are_decided_once() {
    for seed in 0..12 {
        let mut w = casa();
        w.n.seed = seed;
        w.unreachable.insert(2);
        assert!(w.overhears(&locked(2, 1, 3, 0x20), 0, false));
        let id = w.n.last_id;
        w.n.mark(id, UNTRIED, false);
        w.n.wait(1, true, BACK, 0);
        w.n.fresh = true;
        w.turns.clear();
        while !w.n.in_air {
            w.pass(500);
        }
        assert!(!w.n.both);
        w.n.new_chance(&[1], &mut w.disk);
        assert!(!w.n.is_vain(id));
        w.pass(60_000);
        assert!(w.turns.len() == 1 || w.turns[1..] == [0, 1], "{:?}", w.turns);
        // Two that count go both ways, whatever happens in between
        w.n.back(1, &mut w.disk);
        w.turns.clear();
        while w.turns.is_empty() {
            w.pass(500);
        }
        w.n.mark(id, UNTRIED, false);
        w.pass(60_000);
        assert_eq!(w.turns, [0, 1]);
    }
}

/// The radio here doesn't take a message, or doesn't answer. Bob got nothing, so that says nothing about
/// him. Found by a review.
#[test]
fn what_never_went_out_was_not_in_vain() {
    for went in [false, true] {
        let mut w = casa();
        has_app(&mut w, 1);
        assert!(w.overhears(&locked(2, 1, 3, 0x20), 0, false));
        assert_eq!(heard(&mut w, 1, 1, 5, (1, 3), &[7, 8, 9, 10]), 0);
        let id = w.n.last_id;
        w.n.wait(1, true, BACK, 0);
        w.n.new_chance(&[1], &mut w.disk);
        while w.n.next() {}
        w.n.waiting = 0;
        assert!(w.n.hand_on(&mut w.disk));
        (w.n.tries, w.n.both, w.n.went) = (1, true, went);
        w.n.missed(&mut w.disk);
        assert_eq!((w.n.is_vain(id), w.n.waiting), if went { (true, 2) } else { (false, 0) }, "{went}");
        if !went {
            // It stays as it was, and the next try is in a minute. If the radio doesn't take it for
            // hours, that is once an hour, also if his radio is there all the time
            assert!(w.n.failures(1, true) == BACK && !w.n.waits(1, true) && !w.n.went);
            let (mut minutes, mut last, now) = (vec![], w.n.minute, w.n.minute);
            while minutes.len() < 9 {
                w.n.minute += 1;
                w.n.stay(&[2; 32], &mut w.disk);
                if w.n.hand_on(&mut w.disk) {
                    minutes.push(w.n.minute - last);
                    last = w.n.minute;
                    w.n.tries = 1;
                    w.n.missed(&mut w.disk);
                    assert!(!w.n.is_vain(id));
                }
            }
            assert_eq!(minutes, [1, 2, 4, 8, 16, 32, 60, 60, 60]);
            // The radio takes something again, so nothing waits any more
            (w.n.refused, w.n.minute) = (0, now);
            w.passed.clear();
            w.pass(2 * 60_000);
            assert!(!w.passed.is_empty());
        }
    }
    // His app wants one, and the chip can't be read just then. It goes out anyway, not hours later
    let mut w = casa();
    has_app(&mut w, 2);
    assert!(w.overhears(&locked(2, 1, 3, 0x20), 0, true));
    let m = *w.n.numbered(w.n.last_id).unwrap();
    w.n.wait(1, true, STUCK, 240);
    w.n.fresh = false;
    w.disk.stop = (2, 0);
    assert_eq!(w.n.wants(1, &m, &mut w.disk), None);
    assert!(w.disk.stop == (0, 0) && w.n.failures(1, true) == BACK && w.n.fresh);
    // But if it's for a radio that isn't his any more, there is nothing to wake up for
    w.n.wait(1, true, STUCK, 240);
    w.n.fresh = false;
    w.n.users[1].key[0] = 0x77;
    assert_eq!(w.n.wants(1, &m, &mut w.disk), None);
    assert!(w.n.failures(1, true) == STUCK && !w.n.fresh);
    // Two wait, one was in vain, and the chip can't be read for the other one: that one goes soon
    for unread in [false, true] {
        let mut w = casa();
        assert!(w.overhears(&locked(2, 1, 3, 0x20), 0, false));
        let first = w.n.last_id;
        let mut other = locked(2, 1, 3, 0x20);
        other[25] = 9;
        assert!(w.overhears(&other, 0, false));
        let m = *w.n.numbered(w.n.last_id).unwrap();
        w.n.mark(first, UNTRIED, false);
        assert!(w.n.any_for(1, UNTRIED, &mut w.disk));
        w.n.mark(m.id, UNTRIED, false);
        assert!(!w.n.any_for(1, UNTRIED, &mut w.disk));
        w.n.mark(m.id, UNTRIED, true);
        if unread {
            w.disk.stop = (2, 0);
        } else {
            w.n.users[1].key[0] = 0x77;
        }
        assert_eq!(w.n.any_for(1, UNTRIED, &mut w.disk), unread);
        assert_eq!(w.disk.stop, (0, 0));
    }
    // What the radio takes went out
    let mut w = casa();
    w.unreachable.insert(2);
    assert!(w.overhears(&locked(2, 1, 3, 0x20), 0, false));
    w.n.wait(1, true, 0, 0);
    (w.n.fresh, w.n.refused, w.n.refused_at) = (true, 5, w.n.minute);
    let before = w.n.minute;
    for _ in 0..2 * 3600 {
        if !w.n.in_air {
            w.pass(500);
        }
    }
    assert!(w.n.went && w.n.refused == 0);
    assert_eq!(w.n.minute - before, 16, "it goes on by itself after the pause");
    while w.n.waiting > 0 {
        w.pass(500);
    }
    assert!(!w.n.went && w.n.failures(1, true) == 1);
}

/// The radio takes something else during the pause, so the pause is over.
#[test]
fn the_pause_ends_when_the_radio_takes_something() {
    let mut w = casa();
    w.pass(60_000);
    assert!(w.overhears(&locked(2, 1, 3, 0x20), 0, false));
    w.n.wait(1, true, 0, 0);
    (w.n.refused, w.n.refused_at) = (7, w.n.minute);
    w.passed.clear();
    w.pass(5 * 60_000);
    assert!(w.passed.is_empty() && w.n.refused == 7);
    w.n.reply(&[3; 32], b"Hello", ANSWER);
    w.pass(30_000);
    assert!(w.passed.len() == 1 && w.n.refused == 0, "{:?}", w.passed.len());
}

/// The chip can't be read just now for a normal message. That is no reason to try the locked ones
/// again that were in vain. Found by a review.
#[test]
fn a_chip_that_does_not_answer_is_not_a_radio_that_is_gone() {
    let mut failed = 0;
    for read in 1.. {
        let mut w = casa();
        assert!(w.overhears(&locked(2, 1, 3, 0x20), 0, false));
        let id = w.n.last_id;
        w.n.mark(id, UNTRIED, false);
        w.n.wait(1, true, STUCK, 240);
        w.n.quiet[1] = 0;
        let written = w.n.posted;
        w.clock += 1;
        w.disk.stop = (read + 1, 0);
        w.queue(1, w.clock, b"Hello");
        w.pass(3_000);
        let all = w.disk.stop.0 > 1;
        w.disk.stop = (0, 0);
        assert_eq!(w.n.posted, written + 1);
        failed += w.n.waits(1, false) as u32;
        assert_eq!((w.n.is_vain(id), w.n.failures(1, true)), (true, STUCK), "{read}");
        if all {
            break;   // it didn't read that often
        }
        // But if the radio doesn't confirm, it is gone
        w.n.silent(1, 1, 60, &mut w.disk);
        assert_eq!((w.n.is_vain(id), w.n.failures(1, true)), (false, SOON));
    }
    assert!(failed > 0, "the chip has to fail for the normal message at least once");
    // What couldn't be written down isn't counted
    let mut w = casa();
    w.disk.fail = 2;
    let written = w.n.posted;
    assert!(w.n.keep(1, 1, NOBODY, b"Hello", w.now, &mut w.disk).is_none() && w.n.posted == written);
}

/// The chip can't be read when the only locked message should go out. It goes a minute later, and not
/// only when something else happens. Found by a review.
#[test]
fn a_locked_message_that_could_not_be_read_goes_out_later() {
    let mut w = casa();
    assert!(w.overhears(&locked(2, 1, 3, 0x20), 0, false));
    w.n.wait(1, true, 0, 0);
    w.passed.clear();
    w.disk.stop = (2, 0);
    assert!(!w.n.hand_on(&mut w.disk) && w.n.unread);
    w.n.fresh = false;
    w.pass(2 * 60_000);
    assert!(w.passed.len() == 1 && !w.n.unread, "{}", w.passed.len());
    // If it's for nobody here any more, it isn't looked for every minute
    let mut w = casa();
    assert!(w.overhears(&locked(2, 1, 3, 0x20), 0, false));
    w.n.wait(1, true, 0, 0);
    w.n.users[1].key[0] = 0x77;
    assert!(!w.n.hand_on(&mut w.disk) && !w.n.unread);
}

/// The radio here doesn't take a normal message. That says nothing about the locked ones that were in
/// vain. Found by a review.
#[test]
fn a_normal_message_that_never_went_out_says_nothing() {
    for went in [false, true] {
        let mut w = casa();
        assert!(w.overhears(&locked(2, 1, 3, 0x20), 0, false));
        let id = w.n.last_id;
        w.n.mark(id, UNTRIED, false);
        w.n.wait(1, true, STUCK, 240);
        while w.n.next() {}
        w.n.waiting = 0;
        w.n.reply(&[2; 32], b"Hello", About { user: 1, ..ANSWER });
        (w.n.tries, w.n.went) = (3, went);
        w.n.missed(&mut w.disk);
        assert!(w.n.waiting == 0 && w.n.waits(1, false) && w.n.failures(1, false) == 1);
        assert_eq!((w.n.is_vain(id), w.n.failures(1, true)), if went { (false, SOON) } else { (true, STUCK) });
    }
}

/// Wanted again while it is in the list already: it is there once, and no other one has to go.
#[test]
fn wanted_twice_is_once_in_the_list() {
    let mut w = casa();
    has_app(&mut w, 2);
    w.unreachable.insert(2);
    let mut all = vec![];
    for i in 0..8 {
        let mut p = locked(2, 1, 3, 0x20);
        p[25] = i;
        assert!(w.overhears(&p, 0, false));
        all.push(*w.n.numbered(w.n.last_id).unwrap());
    }
    for m in &all {
        w.n.wants(1, m, &mut w.disk);
    }
    w.n.wants(1, &all[3], &mut w.disk);
    let ids = |i: &[usize]| i.iter().map(|i| all[*i].id).collect::<Vec<_>>();
    assert_eq!(w.n.wanted.to_vec(), ids(&[0, 1, 2, 4, 5, 6, 7, 3]));
}

/// Somebody wants to join. Each of those in charge gets that, but nobody wrote it.
#[test]
fn a_request_is_not_a_post() {
    let mut w = casa();
    w.dm(1, "ADD carol admin");
    let (posted, last) = (w.n.posted, w.n.last_id);
    w.n.request(1, w.now, &mut w.disk);
    assert!(w.n.last_id == last + 2 && w.n.posted == posted);
}

/// His app wants the second one first, and the radio here doesn't take it. It is still the first one after
/// that. But if the radio never takes it, the others get their turn. Found by a review.
#[test]
fn what_is_refused_keeps_its_place_once() {
    for wanted in [true, false] {
        let mut w = casa();
        has_app(&mut w, 2);
        w.unreachable.insert(2);
        let mut all = vec![];
        for i in 0..4 {
            let mut p = locked(2, 1, 3, 0x20);
            p[25] = i;
            assert!(w.overhears(&p, 0, false));
            all.push(*w.n.numbered(w.n.last_id).unwrap());
        }
        if wanted {
            w.n.wants(1, &all[1], &mut w.disk);
            w.n.wants(1, &all[2], &mut w.disk);
        }
        while w.n.next() {}
        w.n.waiting = 0;
        let mut order = vec![];
        for _ in 0..4 {
            w.n.wait(1, true, BACK, 0);
            w.n.minute += 100;
            assert!(w.n.hand_on(&mut w.disk));
            order.push(all.iter().position(|m| m.id == w.n.queue[w.n.head as usize].read).unwrap());
            (w.n.tries, w.n.went) = (1, false);
            w.n.missed(&mut w.disk);
            let left = w.n.wanted.iter().filter(|x| **x > 0).count();
            assert_eq!(left, if wanted { [2, 1, 1, 0][order.len() - 1] } else { 0 });
        }
        assert_eq!(order, if wanted { [1, 1, 0, 2] } else { [0, 0, 1, 2] }, "{wanted}");
        assert!(w.n.failures(1, true) == BACK && !w.n.waits(1, true) && !all.iter().any(|m| w.n.is_vain(m.id)), "that says nothing about his radio");
    }
}

/// The radio here never takes one of them for each person, but everything else. All others go out, also
/// one that was in vain before, however many people that are, and whatever the board sends in between.
/// Found by three reviews.
#[test]
fn what_is_never_taken_does_not_block_the_others() {
    for people in [1, 2, 4, 5, 8] {
        let mut w = casa();
        for who in 3..=1 + people {
            w.login(who);
            w.dm(who, &format!("REGISTER user{who}"));
            join(&mut w, who);
        }
        let mut good = vec![];
        for i in 0..4 {
            for to in 2..=1 + people {
                let mut p = locked(to, 1, 3, 0x20);
                p[25] = i;
                assert!(w.overhears(&p, 0, false), "{to}");
                if i == 0 {
                    w.refused.push(p);
                } else {
                    w.n.mark(w.n.last_id, UNTRIED, i < 3);
                    good.push(p);
                }
            }
        }
        let mut answers = 0;
        for _ in 0..12 * people as usize {
            w.pass(5 * 60_000);
            answers += !w.dm(1, "PING").is_empty() as u8;
        }
        assert!(answers > 5, "{answers}");
        for p in &good {
            assert_eq!(w.passed.iter().filter(|x| x.2 == *p).count(), 1, "{people}");
        }
        assert_eq!(w.passed.len(), good.len());
        // And those too, as soon as the radio takes them
        w.refused.clear();
        w.pass(2 * HOUR);
        assert_eq!(w.passed.len(), good.len() + people as usize);
        // The last one was refused, and is gone before the next try. Then it doesn't look for more each minute
        let p = locked(2, 1, 3, 0x70);
        w.refused.push(p.clone());
        assert!(w.overhears(&p, 0, false));
        w.pass(30_000);
        assert!(w.n.refused > 0);
        assert!(w.n.on_radio(w.n.last_id, true, &mut w.disk));
        w.pass(HOUR);
        assert_eq!(w.n.refused, 0);
    }
}

/// One can't be opened, and his radio isn't there. The radio here refused the other one twice, and then
/// it works again. So they still take turns. Found by a review.
#[test]
fn what_was_refused_gets_its_turn_later() {
    let mut w = casa();
    w.unreachable.insert(2);
    let (one, mut two) = (locked(2, 1, 3, 0x20), locked(2, 1, 3, 0x20));
    two[25] = 1;
    assert!(w.overhears(&one, 0, false) && w.overhears(&two, 0, false));
    w.refused.extend([one.clone(), two.clone()]);
    w.pass(3 * HOUR);
    assert!(w.passed.is_empty() && w.n.kept.has(1) && w.n.any_order.has(1));
    w.refused.clear();
    w.pass(12 * HOUR);
    let n = |p: &[u8]| w.passed.iter().filter(|x| x.2 == p).count();
    assert!(n(&one) > 2 && n(&one).abs_diff(n(&two)) <= 2, "{} {}", n(&one), n(&two));
    assert!(!w.n.kept.has(1) && !w.n.any_order.has(1));
}

/// Whose messages these are, up to the last account.
#[test]
fn accounts_are_told_apart() {
    let mut some = Accounts([0; 8]);
    for a in [0, 31, 32, 200, 255] {
        some.set(a, true);
    }
    assert_eq!((0..=255).filter(|a| some.has(*a)).collect::<Vec<u8>>(), [0, 31, 32, 200, 255]);
    some.set(32, false);
    some.set(33, false);
    assert_eq!((0..=255).filter(|a| some.has(*a)).collect::<Vec<u8>>(), [0, 31, 200, 255]);
}

/// His app asks for it just before it goes out, and then the radio here doesn't take it. So it is still
/// the first one. Found by a review.
#[test]
fn what_is_wanted_at_the_last_moment_keeps_its_place() {
    for sending in [false, true] {
        let mut w = casa();
        has_app(&mut w, 2);
        w.unreachable.insert(2);
        assert!(w.overhears(&locked(2, 1, 3, 0x20), 0, false));
        let m = *w.n.numbered(w.n.last_id).unwrap();
        while w.n.next() {}
        w.n.waiting = 0;
        w.n.wait(1, true, BACK, 0);
        w.n.minute += 100;
        assert!(w.n.hand_on(&mut w.disk) && !w.n.favoured);
        w.n.busy = if sending { SEND } else { 0 };
        w.n.wants(1, &m, &mut w.disk);
        assert_eq!((w.n.favoured, w.n.wanted.contains(&m.id)), (!sending, sending));
        w.n.favoured = true;
        w.n.busy = 0;
        (w.n.tries, w.n.went) = (1, false);
        w.n.missed(&mut w.disk);
        assert_eq!(w.n.wanted.iter().filter(|x| **x == m.id).count(), 1, "{sending}");
    }
}

/// What waits for a radio, all states at once. The chip is only read for those that could change that.
/// Found by a review.
#[test]
fn all_states_in_one_pass() {
    let mut w = casa();
    link(&mut w, 2, 5);
    has_app(&mut w, 5);
    let other = w.n.who(&[5; 32]).unwrap();
    w.unreachable.extend([2, 5]);
    assert_eq!(w.n.all_for(1, &mut w.disk), None);
    let mut ids = vec![];
    for (i, to) in [5, 2, 2, 2, 2, 5].into_iter().enumerate() {
        assert!(w.overhears(&locked(to, 1, 3, 0x10 * (i as u8 + 1)), 0, false));
        ids.push(w.n.last_id);
        w.n.mark(w.n.last_id, UNTRIED, false);
    }
    let all = |w: &mut World, u: u8| {
        let before = w.disk.read;
        (w.n.all_for(u, &mut w.disk), (w.disk.read - before) / 260)
    };
    // Those for the other radio don't count, but only the chip knows that
    assert_eq!(all(&mut w, 1), (Some(0), 2));
    w.n.mark(ids[0], UNTRIED, true);
    assert_eq!((all(&mut w, 1), all(&mut w, other)), ((Some(0), 2), (Some(UNTRIED), 1)));
    w.n.mark(ids[2], ASKED_FOR, true);
    w.n.mark(ids[3], UNTRIED, true);
    assert_eq!(all(&mut w, 1), (Some(UNTRIED | ASKED_FOR), 4));
    // Maybe one is for it, if the chip can't be read just now
    let mut w = casa();
    w.unreachable.insert(2);
    assert!(w.overhears(&locked(2, 1, 3, 0x20), 0, false));
    w.disk.stop = (2, 0);
    assert_eq!(w.n.all_for(1, &mut w.disk), Some(UNTRIED));
}

/// Two were in vain, the radio is gone for hours, and the chip can't be read for one of them. Both get a
/// new chance, or only the other one would ever go out. Found by a review.
#[test]
fn a_new_chance_also_if_it_cannot_be_read() {
    for read in 1..4 {
        let mut w = casa();
        let mut ids = vec![];
        for i in 0..2 {
            let mut p = locked(2, 1, 3, 0x20);
            p[25] = i;
            assert!(w.overhears(&p, 0, false));
            ids.push(w.n.last_id);
            w.n.mark(w.n.last_id, UNTRIED, false);
        }
        w.disk.stop = (read + 1, 0);
        w.n.new_chance(&[1], &mut w.disk);
        assert!(!w.n.is_vain(ids[0]) && !w.n.is_vain(ids[1]), "{read}");
        // But not those of somebody else
        w.n.mark(ids[0], UNTRIED, false);
        w.disk.stop = (2, 0);
        w.n.new_chance(&[2], &mut w.disk);
        assert!(w.n.is_vain(ids[0]));
    }
}

/// What is on its way, and what isn't. Only then `start_over` has something to do.
#[test]
fn starting_over_is_only_for_what_is_on_its_way() {
    let start = || {
        let mut w = casa();
        w.unreachable.extend([2, 3]);
        assert!(w.overhears(&locked(2, 1, 3, 0x20), 0, false));
        let id = w.n.last_id;
        w.n.wait(1, true, 3, 0);
        assert!(w.n.hand_on(&mut w.disk));
        w.n.wanted[0] = id;
        (w.n.tries, w.n.went) = (1, true);
        (w, id)
    };
    let state = |w: &World, id: u32| {
        assert_eq!(w.n.numbered(id).unwrap().room & TURN, 0, "it had its turn");
        (w.n.tries, w.n.again, w.n.wanted[0] == id)
    };
    // It waits for its second try, or was just given to the radio
    let (mut w, id) = start();
    w.n.start_over(id);
    assert!(state(&w, id) == (0, false, false) && !w.n.went, "what went before doesn't count");
    for (busy, in_air) in [(SEND, false), (0, true)] {
        let (mut w, id) = start();
        (w.n.busy, w.n.in_air) = (busy, in_air);
        w.n.start_over(id);
        assert_eq!(state(&w, id), (1, true, true));
    }
    // Something else is on its way, only the words about who wrote it, or nothing any more
    let (mut w, id) = start();
    w.n.start_over(id + 1);
    assert_eq!(state(&w, id), (1, false, true));
    let head = w.n.head as usize;
    w.n.queue[head].at = 7;
    w.n.start_over(id);
    assert_eq!(state(&w, id), (1, false, true));
    w.n.queue[head].at = 0;
    w.n.waiting = 0;
    w.n.start_over(id);
    assert_eq!(state(&w, id), (1, false, true));
    // An answer to a command, between two tries. The number of a message isn't what it is about
    let (mut w, _) = start();
    while w.n.next() {}
    w.n.reply(&[2; 32], b"pong", About { user: 1, ..ANSWER });
    w.n.tries = 1;
    w.n.back(1, &mut w.disk);
    assert_eq!((w.n.tries, w.n.again), (1, false));
    // Carol comes back, and that one is for Bob
    let (mut w, id) = start();
    w.n.in_air = true;
    w.n.back(2, &mut w.disk);
    assert_eq!(state(&w, id), (1, false, true));
    w.n.back(1, &mut w.disk);
    assert_eq!(state(&w, id), (1, true, true));
}

/// It went out once, his app asks for it, and it goes out again. The receipt for the first time comes just
/// while the radio takes that. So he has it. Found by a review.
#[test]
fn a_late_receipt_counts_after_starting_over() {
    for after in [false, true] {
        let mut w = casa();
        has_app(&mut w, 2);
        w.unreachable.insert(2);
        assert!(w.overhears(&locked(2, 1, 3, 0x20), 77, false));
        let id = w.n.last_id;
        while w.n.next() {}
        w.n.waiting = 0;
        w.n.wait(1, true, BACK, 0);
        assert!(w.n.hand_on(&mut w.disk));
        (w.n.tries, w.n.went, w.n.acks) = (1, true, [77, 0, 0, 0]);
        // His app names it twice, and asks once more
        for _ in 0..2 {
            asks(&mut w, 2, &[&[2, 200, 8, 0, 2][..], &id.to_le_bytes(), &id.to_le_bytes()].concat(), 156);
        }
        assert!(w.n.tries == 0 && !w.n.went && w.n.waiting == 1);
        w.n.air = HALL_AIR_MAX;
        w.n.tick(w.now, true, &mut w.disk, &mut Buf::new());
        assert!(w.n.busy == SEND);
        // Or just after that, and the second time has another number
        let mut both = [[&[0x82][..], &77u32.to_le_bytes(), &[0; 4]].concat(), [&[6, 0][..], &78u32.to_le_bytes(), &4000u32.to_le_bytes()].concat()];
        both.rotate_left(after as usize);
        for f in &both {
            w.feed(f);
        }
        assert!(w.n.waiting == 0 && w.n.numbered(id).unwrap().room & ON_RADIO > 0, "{after}");
    }
}

/// His app asks for one that still has to go out, and the chip can't be written just then. It goes out all
/// the same, and not hours later. Found by a review.
#[test]
fn wanted_although_the_chip_does_not_work() {
    for (fail, there) in [(0, false), (2, false), (2, true)] {
        let mut w = casa();
        has_app(&mut w, 2);
        w.unreachable.insert(2);
        assert!(w.overhears(&locked(2, 1, 3, 0x20), 0, false));
        let id = w.n.last_id;
        assert!(!there || w.n.on_radio(id, true, &mut w.disk));
        assert_eq!(w.n.numbered(id).unwrap().room & ON_RADIO > 0, there);
        while w.n.next() {}
        w.n.waiting = 0;
        w.n.stay(&[2; 32], &mut w.disk);
        w.n.wait(1, true, STUCK, RETRY_LATER);
        w.disk.fail = fail;
        asks(&mut w, 2, &[&[2, 200, 8, 0, 1][..], &id.to_le_bytes()].concat(), 156);
        assert_eq!((w.n.waits(1, true), w.n.wanted.contains(&id)), (there, !there), "{fail} {there}");
        // But only the first time before all others
        w.n.wanted = [0; 8];
        w.disk.fail = fail;
        asks(&mut w, 2, &[&[2, 200, 8, 0, 1][..], &id.to_le_bytes()].concat(), 156);
        assert_eq!(w.n.wanted, [0; 8]);
    }
}

/// The board sends a message on, and just then the app of the sender says that it's real. So it gets
/// another number, and the receipt of his radio still counts for it. Found by a review.
#[test]
fn a_new_number_while_it_is_on_its_way() {
    for confirmed in [true, false] {
        let mut w = casa();
        has_app(&mut w, 1);
        let one = locked(2, 1, 3, 0x20);
        w.unreachable.insert(2);
        w.n.wait(1, true, BACK, 0);
        assert!(w.overhears(&one, 0, false));
        let id = w.n.last_id;
        w.n.wait(1, true, BACK, 0);
        while !w.n.in_air {
            w.pass(500);
        }
        assert_eq!(heard(&mut w, 1, 1, 5, (1, 3), &[7, 8, 9, 10]), 0);
        let new = w.n.last_id;
        assert!(new > id && w.n.in_air && w.n.queue[w.n.head as usize].read == new);
        assert!(w.n.numbered(new).unwrap().room & (TURN | UNTRIED) == UNTRIED);
        w.sent.clear();
        if confirmed {
            w.n.delivered(&mut w.disk);
            assert!(!w.n.all().any(|m| is_locked(m.room) && m.room & ON_RADIO == 0));
            w.pass(HOUR);
            assert!(w.passed.len() == 1 && to(&w, 2) == [""; 0]);
        } else {
            // Then it was in vain like any other: once each way
            w.pass(60_000);
            assert!(w.n.is_vain(new));
            assert_eq!(w.turns, [0, 1]);
            // And because her app said so, he hears who it is from
            assert!(to(&w, 2)[0].starts_with("alice wants to write to you"));
        }
    }
}

/// His app asks for one that waits for airtime. That changes nothing: it goes out once each way.
#[test]
fn asking_before_it_goes_out_is_no_reason_for_more() {
    for sent in [0, 1] {
        let mut w = casa();
        has_app(&mut w, 2);
        let one = locked(2, 1, 3, 0x20);
        w.rubbish.push(one.clone());
        w.n.wait(1, true, BACK, 0);
        assert!(w.overhears(&one, 0, false));
        let id = w.n.last_id;
        w.n.wait(1, true, BACK, 0);
        while w.passed.len() < sent {
            w.pass(500);
        }
        if sent == 0 {
            w.n.hand_on(&mut w.disk);
        }
        while w.n.in_air {
            // One try is over, and there is no airtime for the next one
            w.n.air = 0;
            w.pass(500);
        }
        w.n.air = 0;
        assert!(w.n.waiting > 0 && w.passed.len() == sent && w.n.tries == sent as u8);
        w.passed.clear();
        w.turns.clear();
        // The answer needs airtime, and then there is none again until the next minute
        w.n.air = HALL_AIR_MAX;
        assert_eq!(asks(&mut w, 2, &[&[2, 200, 8, 0, 1][..], &id.to_le_bytes()].concat(), 156).take(1), [2]);
        assert!(w.n.waiting > 0 && w.n.tries == 0 && w.n.numbered(id).unwrap().room & (WANTED | TURN) == WANTED);
        assert!(!w.n.wanted.contains(&id), "that was its turn");
        w.pass(120_000);
        assert_eq!(w.turns, [0, 1], "{sent}");
    }
}

/// Bob's app asks for a message while the board is still waiting for its receipt. That one is in vain,
/// but it goes out again right away. Found by a review.
#[test]
fn asking_while_it_is_on_its_way_counts() {
    for busy in [false, true] {
        let mut w = casa();
        has_app(&mut w, 2);
        let one = locked(2, 1, 3, 0x20);
        w.rubbish.push(one.clone());
        w.n.wait(1, true, BACK, 0);
        assert!(w.overhears(&one, 0, false));
        let id = w.n.last_id;
        w.n.wait(1, true, BACK, 0);
        while w.passed.len() < 2 {
            w.pass(1_000);
        }
        assert!(w.n.waiting > 0 && !w.n.is_vain(id));
        if busy {
            // Another one never had its turn, and this one was wanted before
            w.unreachable.insert(2);
            assert!(w.overhears(&locked(2, 1, 3, 0x40), 0, false));
            w.n.messages.iter_mut().find(|m| m.id == id).unwrap().room |= WANTED;
        }
        let before = w.passed.len();
        assert_eq!(asks(&mut w, 2, &[&[2, 200, 8, 0, 1][..], &id.to_le_bytes()].concat(), 156).take(1), [2]);
        w.rubbish.clear();
        w.unreachable.clear();
        w.pass(60_000);
        assert!(w.passed[before..].iter().any(|p| p.2 == one), "{busy}");
        assert!(!w.n.all().any(|m| is_locked(m.room) && m.room & ON_RADIO == 0));
    }
    // Without that it waits
    let mut w = casa();
    let one = locked(2, 1, 3, 0x20);
    w.rubbish.push(one.clone());
    assert!(w.overhears(&one, 0, false));
    w.n.wait(1, true, BACK, 0);
    w.pass(5 * 60_000);
    assert!(w.passed.len() == 2 && w.n.is_vain(w.n.last_id) && w.n.failures(1, true) == STUCK);
}

/// What happens for one of Bob's radios changes nothing for the other one, which is off.
#[test]
fn linked_radios_have_turns_of_their_own() {
    let mut w = casa();
    link(&mut w, 2, 5);
    has_app(&mut w, 5);
    let other = w.n.who(&[5; 32]).unwrap();
    w.unreachable.extend([2, 5]);
    let mut ids = vec![];
    for (to, what) in [(2, 0x10), (2, 0x20), (5, 0x30), (5, 0x40)] {
        assert!(w.overhears(&locked(to, 1, 3, what), 0, false));
        ids.push(w.n.last_id);
        w.n.mark(w.n.last_id, TURN, false);
    }
    // One of them begins again
    w.n.wait(1, true, 3, 60);
    w.n.wait(other, true, 3, 0);
    assert!(w.n.hand_on(&mut w.disk));
    let turns = |w: &World| ids.iter().map(|i| w.n.numbered(*i).unwrap().room & TURN > 0).collect::<Vec<_>>();
    assert_eq!(turns(&w), [false, false, false, true]);
    while w.n.next() {}
    // It wants a message for the first one, while that is on its way. That one is still off
    w.n.wait(other, true, 3, 60);
    w.n.wait(1, true, 3, 0);
    w.n.fresh = true;
    let before = w.passed.len();
    while w.passed.len() == before {
        w.pass(1_000);
    }
    let id = w.n.queue[w.n.head as usize].read;
    asks(&mut w, 5, &[&[2, 200, 8, 0, 1][..], &id.to_le_bytes()].concat(), 156);
    assert!(w.n.waiting > 0 && w.n.numbered(id).unwrap().room & TURN > 0);
    while w.n.waiting > 0 {
        w.pass(1_000);
    }
    assert_eq!(w.n.failures(1, true), 4);
}

/// His app asks for many at once, in a minute in which the others get a chance too. Each message is
/// read a few times, not once more for each one that it asks for. Found by a review.
#[test]
fn asking_for_many_reads_each_a_few_times() {
    let mut w = casa();
    link(&mut w, 2, 5);
    has_app(&mut w, 2);
    let five = w.n.who(&[5; 32]).unwrap();
    w.unreachable.extend([2, 5]);
    let mut ids = [vec![], vec![]];
    for i in 0..20 {
        let to = if i < 10 { 2 } else { 5 };
        let mut p = locked(to, 1, 3, 0x20);
        p[25] = i;
        assert!(w.overhears(&p, 0, false));
        ids[(i >= 10) as usize].push(w.n.last_id);
    }
    let ask = |w: &mut World| {
        let numbers: Vec<u8> = ids[0].iter().flat_map(|i| i.to_le_bytes()).collect();
        asks(w, 2, &[&[2, 200, 8, 0, 10][..], &numbers].concat(), 156);
    };
    ask(&mut w);
    let mut reads = [0; 2];
    for by_chance in [false, true] {
        while w.n.one_in_eight(1) != by_chance {
            w.pass(60_000);
        }
        w.n.quiet[1] = 0;
        w.n.all().map(|m| m.id).collect::<Vec<_>>().into_iter().for_each(|i| w.n.mark(i, UNTRIED, false));
        w.n.wait(1, true, STUCK, 240);
        w.n.wait(five, true, STUCK, 240);
        let before = w.disk.read;
        ask(&mut w);
        reads[by_chance as usize] = (w.disk.read - before) / 260;
        assert!(ids[0].iter().all(|i| !w.n.is_vain(*i)) && ids[1].iter().all(|i| w.n.is_vain(*i)));
    }
    assert!(reads[1] <= reads[0] + 20, "{reads:?}");
}

/// Many messages wait for one of Bob's eight radios, which is off. Looking for one that can go reads
/// each of them once, not once for each other radio. Found by a review.
#[test]
fn linked_radios_do_not_read_everything_again() {
    let mut w = casa();
    for r in 10..17 {
        link(&mut w, 2, r);
    }
    let radios: Vec<u8> = w.n.radios(1).collect();
    assert_eq!(radios.len(), RADIOS);
    w.unreachable.extend([2, 10, 11, 12, 13, 14, 15, 16]);
    for i in 0..FAVOURS as u8 {
        let mut p = locked(10, 1, 3, 0x20);
        p[25] = i;
        assert!(w.overhears(&p, 0, false));
    }
    let off = w.n.who(&[10; 32]).unwrap();
    for r in &radios {
        w.n.wait(*r, true, if *r == off { 3 } else { 0 }, if *r == off { 60 } else { 0 });
    }
    let before = w.disk.read;
    assert!(!w.n.hand_on(&mut w.disk));
    assert_eq!((w.disk.read - before) / 260, FAVOURS);
    // Nothing at all if all of them have to wait, or if something new comes and nobody has to
    let before = w.disk.read;
    radios.iter().for_each(|r| w.n.wait(*r, true, 3, 60));
    assert!(!w.n.hand_on(&mut w.disk) && w.disk.read == before);
    let mut reads = vec![];
    for (failed, what) in [(0, 0x50), (3, 0x60)] {
        w.n.wait(off, true, failed, 0);
        let (before, mut p) = (w.disk.read, locked(10, 1, 3, 0x20));
        p[25] = what;
        assert!(w.overhears(&p, 0, false));
        reads.push((w.disk.read - before) / 260);
    }
    assert!(reads[1] > reads[0], "{reads:?}");
    // What goes is read once too, and what is deleted isn't
    let mut one = w.disk.clone();
    w.n.wait(off, true, 0, 0);
    let before = one.read;
    assert!(w.n.hand_on(&mut one) && one.read == before + 260);
    while w.n.next() {}
    let ids: Vec<u32> = w.n.all().filter(|m| is_locked(m.room)).map(|m| m.id).collect();
    for id in &ids[1..] {
        w.n.mark(*id, UNTRIED, false);
        w.n.drop_message(*id);
    }
    w.n.mark(ids[0], UNTRIED, false);
    // Neither is what is for somebody else
    assert!(w.overhears(&locked(3, 1, 3, 0x70), 0, false));
    w.n.mark(w.n.last_id, UNTRIED, false);
    let before = w.disk.read;
    w.n.back(off, &mut w.disk);
    assert_eq!(w.disk.read, before + 260);
    w.n.drop_message(w.n.last_id);
    // Of those that can go, it takes the one that is there
    assert!(w.overhears(&locked(12, 1, 3, 0x40), 0, false));
    w.n.wait(off, true, 3, 60);
    assert!(w.n.hand_on(&mut w.disk));
    assert_eq!(w.n.queue[w.n.head as usize].user, w.n.who(&[12; 32]).unwrap());
}

/// Bob's other radio is off, or comes back, or its app asks. That says nothing about this one, where
/// something is in vain. Found by a review.
#[test]
fn each_radio_stands_for_itself() {
    let mut w = casa();
    has_app(&mut w, 1);
    link(&mut w, 2, 5);
    has_app(&mut w, 5);
    let five = w.n.who(&[5; 32]).unwrap();
    let (bad, off) = (locked(2, 1, 3, 0x20), locked(5, 1, 3, 0x30));
    w.rubbish.push(bad.clone());
    w.unreachable.insert(5);
    assert!(w.overhears(&bad, 0, false));
    let first = w.n.last_id;
    assert!(w.overhears(&off, 0, false));
    let second = w.n.last_id;
    let open = |w: &mut World, minutes: u32| (0..minutes).for_each(|_| {
        w.n.stay(&[2; 32], &mut w.disk);
        w.pass(60_000);
    });
    open(&mut w, 30);
    assert!(w.n.is_vain(first) && !w.n.is_vain(second) && w.n.failures(1, true) == STUCK);
    // A lot arrives on the first one meanwhile
    w.passed.clear();
    for i in 0..30u8 {
        let mut p = locked(2, 3, 3, 0x70);
        p[25] = i;
        w.n.wait(1, true, BACK, 0);
        assert!(w.overhears(&p, 0, false));
        open(&mut w, 10);
        assert!(w.passed.iter().any(|x| x.2 == p));
    }
    let tries = w.passed.iter().filter(|x| x.2 == bad).count();
    assert!((1..=15).contains(&tries), "{tries}");
    // The other one is back
    w.unreachable.clear();
    w.n.wait(1, true, STUCK, 240);
    w.n.mark(second, UNTRIED, false);
    w.n.back(five, &mut w.disk);
    assert!(w.n.is_vain(first) && !w.n.is_vain(second) && w.n.failures(1, true) == STUCK && w.n.failures(five, true) == BACK);
    // Its app asks for one that only the first one can open, and for its own
    w.n.stay(&[5; 32], &mut w.disk);
    w.n.wait(five, true, STUCK, 240);
    asks(&mut w, 5, &[&[2, 200, 8, 0, 1][..], &first.to_le_bytes()].concat(), 156);
    assert_eq!((w.n.failures(1, true), w.n.failures(five, true)), (BACK, STUCK));
    w.n.wait(1, true, 0, 0);
    asks(&mut w, 5, &[&[2, 200, 8, 0, 1][..], &first.to_le_bytes()].concat(), 156);
    assert_eq!((w.n.failures(1, true), w.n.failures(five, true)), (0, STUCK));
    asks(&mut w, 5, &[&[2, 200, 8, 0, 1][..], &second.to_le_bytes()].concat(), 156);
    assert_eq!((w.n.failures(1, true), w.n.failures(five, true)), (0, BACK));
}

/// What was in vain is gone, so there is no reason to wait any more. Found by a review.
#[test]
fn a_new_message_does_not_wait_for_one_that_is_gone() {
    let mut w = casa();
    has_app(&mut w, 1);
    let (bad, next) = (locked(2, 1, 3, 0x20), locked(2, 3, 3, 0x30));
    w.rubbish.push(bad.clone());
    assert!(w.overhears(&bad, 0, false));
    let open = |w: &mut World, minutes: u32| (0..minutes).for_each(|_| {
        w.n.stay(&[2; 32], &mut w.disk);
        w.pass(60_000);
    });
    open(&mut w, 20);
    assert_eq!(w.n.failures(1, true), STUCK);
    let id = w.n.last_id;
    assert_eq!(asks(&mut w, 1, &[&[11, 1][..], &var(id)].concat(), 156).take(2), [11, 1]);
    w.passed.clear();
    assert!(w.overhears(&next, 0, false));
    w.pass(10_000);
    assert_eq!(w.passed.len(), 1);
    // If one still waits, it's in vain as before
    let mut w = casa();
    w.rubbish.push(bad.clone());
    assert!(w.overhears(&bad, 0, false));
    open(&mut w, 20);
    assert!(w.overhears(&next, 0, false) && w.n.failures(1, true) == STUCK && w.n.waits(1, true));
    // Only half a question is no sign of life
    w.pass(HOUR);
    let (before, mut out) = (w.n.here[1], Buf::new());
    for q in [&[2, 200, 8, 0, 1][..], &[2, 200, 8, 0, 2, 1, 0, 0, 0], &[2, 200, 8, 0]] {
        w.n.air = HALL_AIR_MAX;
        w.n.ask(&[2; 32], &crate::sync::Question { text: q, sent: w.now.unix, most: 156 }, w.now, &mut w.disk, &mut out);
        assert_eq!(w.n.here[1], before);
    }
    w.n.ask(&[2; 32], &crate::sync::Question { text: &[2, 200, 8, 0, 0], sent: w.now.unix, most: 156 }, w.now, &mut w.disk, &mut out);
    assert!(w.n.here[1] > before);
    // What was for a radio that he doesn't have any more is not for this one
    let mut w = casa();
    link(&mut w, 2, 5);
    w.unreachable.insert(5);
    assert!(w.overhears(&locked(5, 1, 3, 0x40), 0, false));
    let mut r = Answer::new();
    w.n.unlink(w.n.who(&[5; 32]).unwrap(), None, &mut w.disk, &mut r);
    assert!(w.n.all().any(|m| is_locked(m.room)) && !w.n.any_for(1, 0, &mut w.disk));
}

/// The board is about to tell Bob how to add Alice, and then there is no reason for it any more.
#[test]
fn nobody_hears_how_to_add_somebody_without_a_reason() {
    let start = || {
        let mut w = casa();
        link(&mut w, 1, 6);
        has_app(&mut w, 1);
        let one = locked(2, 6, 3, 0x20);
        w.unreachable.insert(2);
        assert!(w.overhears(&one, 0, false));
        assert_eq!(heard(&mut w, 1, 1, 5, (1, 3), &[7, 8, 9, 10]), 0);
        let id = w.n.last_id;
        assert!(w.n.introduce(1, id, &mut w.disk) && w.n.waiting == 2);
        w.sent.clear();
        (w, id)
    };
    let (mut w, _) = start();
    w.pass(60_000);
    assert!(!to(&w, 2).is_empty());
    // The hint gets no answer. Meanwhile his radio has the message itself, and there is a new one. That
    // doesn't have to wait because of the hint
    let (mut w, id) = start();
    w.n.on_radio(id, true, &mut w.disk);
    w.n.wait(1, true, 0, 0);
    let (failed, waits) = (w.n.failures(1, true), w.n.waits(1, true));
    (w.n.tries, w.n.went) = (1, true);
    w.n.missed(&mut w.disk);
    assert_eq!((w.n.failures(1, true), w.n.waits(1, true)), (failed, waits));
    assert!(!w.n.waits(1, true) && w.n.waiting == 0);
    // The radio here doesn't take the hint. That changes nothing for the message itself
    let (mut w, id) = start();
    let before = *w.n.numbered(id).unwrap();
    (w.n.tries, w.n.went, w.n.favoured) = (1, false, true);
    w.n.missed(&mut w.disk);
    assert!(w.n.numbered(id).unwrap().room == before.room && !w.n.kept.has(1) && !w.n.any_order.has(1) && !w.n.wanted.contains(&id));
    let hinted = |w: &mut World| {
        w.sent.clear();
        w.pass(60_000);
        !to(w, 2).is_empty()
    };
    // Her radio had a receipt after all
    let (mut w, id) = start();
    assert_eq!(asks(&mut w, 1, &[&[11, 1][..], &var(id)].concat(), 156).take(2), [11, 1]);
    assert!(!hinted(&mut w) && w.n.waiting == 0);
    // His other app has the message, so all that's left is a note, without a sender in it
    let mut w = casa();
    let zero = w.n.who(&[3; 32]).unwrap();
    w.n.users[zero as usize].key[0] = 0;
    w.n.users[zero as usize].flags |= APP;
    assert!(w.overhears(&locked(2, 0, 3, 0x20), 0, false));
    let m = *w.n.numbered(w.n.last_id).unwrap();
    assert!(w.n.stranger(1, m.id, &mut w.disk).is_some_and(|s| s.0 == zero));
    // Neither is there a reason once his radio has it
    let place = w.n.messages.iter().position(|x| x.id == m.id).unwrap();
    w.n.messages[place].room |= ON_RADIO;
    assert!(w.n.stranger(1, m.id, &mut w.disk).is_none());
    w.n.messages[place] = m;
    assert!(w.n.on_phone(&m, &mut w.disk));
    assert!(w.n.numbered(m.id).is_some_and(|m| m.room & DONE > 0));
    assert!(w.n.stranger(1, m.id, &mut w.disk).is_none());
    // Nor with the airtime that is for answers
    let (mut w, id) = start();
    while w.n.next() {}
    w.n.waiting = 0;
    w.n.introduced = [0; INTRODUCED];
    let enough = HALL_AIR_MAX / 6 + 4 * airtime(PART, w.n.sf, w.n.bw);
    assert!(enough < HALL_AIR_MAX / 2);
    for (sf, air, sent) in [(12, HALL_AIR_MAX, false), (8, enough - 1, false), (8, enough, true)] {
        (w.n.sf, w.n.bw, w.n.air) = (sf, 62_500, air);
        assert!(w.n.introduce(1, id, &mut w.disk) == sent && (w.n.waiting == 2) == sent);
    }
    // Something else took the airtime since then. What is left is for answers, so it comes another time
    for sent in [false, true] {
        let (mut w, _) = start();
        let cost = airtime(w.n.queue[w.n.head as usize].text.n + 4, w.n.sf, w.n.bw);
        (w.n.air, w.n.air_at) = (HALL_AIR_MAX / 6 + cost - !sent as u32, w.now.ms);
        w.n.tick(w.now, true, &mut w.disk, &mut Buf::new());
        assert_eq!((w.n.busy == SEND, w.n.waiting), (sent, if sent { 2 } else { 0 }));
        assert_eq!(w.n.introduced, [0; INTRODUCED]);
    }
    // An answer may take it
    let (mut w, _) = start();
    while w.n.next() {}
    w.n.waiting = 0;
    w.n.reply(&[3; 32], b"Hello", ANSWER);
    (w.n.air, w.n.air_at) = (HALL_AIR_MAX / 6, w.now.ms);
    w.n.tick(w.now, true, &mut w.disk, &mut Buf::new());
    assert!(w.n.busy == SEND);
    // Whoever writes a command while both wait gets an answer
    let (mut w, id) = start();
    while w.n.next() {}
    w.n.waiting = 0;
    w.n.introduced = [0; INTRODUCED];
    w.n.air = HALL_AIR_MAX;
    while w.n.waiting < QUEUE as u8 - 5 {
        w.n.reply(&[3; 32], b"Hello", ANSWER);
    }
    assert!(!w.n.introduce(1, id, &mut w.disk));
    w.n.next();
    assert!(w.n.introduce(1, id, &mut w.disk) && w.n.waiting as usize <= QUEUE - 4);
    // The words go twice, if his radio is there and doesn't confirm them. What went before says
    // nothing about that
    for both in [true, false] {
        let (mut w, id) = start();
        w.n.wait(1, true, BACK, 0);
        w.n.mark(id, UNTRIED, false);
        w.n.both = both;
        w.pass(60_000);
        assert_eq!(to(&w, 2).len(), 2, "{both}");
    }
    // Not the link alone, if the chip couldn't be read for the words
    let (mut w, _) = start();
    let head = w.n.head as usize;
    w.n.queue[head].at += 2;
    w.pass(20_000);
    assert_eq!(to(&w, 2), [""; 0]);
    // He has our app now
    let (mut w, _) = start();
    has_app(&mut w, 2);
    assert!(!hinted(&mut w));
    // She doesn't have that radio any more
    let (mut w, _) = start();
    let (which, mut r) = (w.n.who(&[6; 32]).unwrap(), Answer::new());
    w.n.unlink(which, None, &mut w.disk, &mut r);
    assert!(r.get().starts_with(b"Done.") && !hinted(&mut w));
}

/// A radio takes the place of another one of the same account, and what waited for that one too.
#[test]
fn a_new_first_radio_waits_for_nothing() {
    let mut w = casa();
    link(&mut w, 2, 5);
    w.unreachable.extend([2, 5]);
    let one = locked(5, 1, 3, 0x10);
    assert!(w.overhears(&one, 0, false));
    w.pass(20 * HOUR);
    let mut r = Answer::new();
    w.n.unlink(w.n.who(&[2; 32]).unwrap(), None, &mut w.disk, &mut r);
    assert!(r.get().starts_with(b"Done.") && w.n.who(&[5; 32]) == Some(1) && w.n.waits(1, true));
    w.unreachable.clear();
    w.passed.clear();
    w.n.stay(&[5; 32], &mut w.disk);
    w.pass(5_000);
    assert_eq!(w.passed.len(), 1);
}

/// More strangers than the board remembers write to Bob. That doesn't take all of the airtime.
#[test]
fn many_strangers_are_not_introduced_all_day() {
    let mut w = casa();
    for who in 10..10 + INTRODUCED as u8 + 4 {
        // No more than 8 new ones a day
        w.pass(4 * HOUR);
        w.login(who);
        assert!(w.dm(who, &format!("REGISTER p{who}")).contains("Welcome"));
        assert!(w.dm(1, &format!("ADD p{who} user")).contains("user"));
        has_app(&mut w, who);
        let one = locked(2, who, 3, 0x10);
        w.rubbish.push(one.clone());
        assert!(w.overhears(&one, 0, false));
        w.pass(30_000);
        assert_eq!(heard(&mut w, who, 1, 35, (1, 3), &[who as u32, 8, 9, 10]), 0);
    }
    w.pass(HOUR);
    let mut day = || {
        w.passed.clear();
        w.sent.clear();
        for _ in 0..24 * 60 {
            w.n.stay(&[2; 32], &mut w.disk);
            w.pass(60_000);
        }
        let hints = to(&w, 2).iter().filter(|s| s.contains("meshcore:") || s.contains("contacts")).count();
        (w.passed.len(), hints)
    };
    // Each of them once more, because he was away
    let (one, two) = (day(), day());
    assert!(one.0 < 66 && one.1 < 46 && two.0 < 30 && two.1 < 16, "{one:?} {two:?}");
}

/// He takes a radio off his account while a locked message is on its way to it.
#[test]
fn nothing_strange_goes_to_a_radio_that_left() {
    let mut w = casa();
    link(&mut w, 2, 5);
    w.unreachable.insert(5);
    let one = locked(5, 1, 3, 0x10);
    assert!(w.overhears(&one, 0, false));
    let mut out = Buf::new();
    while !w.n.queue[w.n.head as usize].text.get().starts_with(b"?") || w.n.waiting == 0 {
        out.clear();
        w.n.tick(w.now, true, &mut w.disk, &mut out);
        w.settle(out.get().to_vec());
        w.now.ms += 1000;
        assert!(w.now.ms < HOUR);
    }
    let which = w.n.who(&[5; 32]).unwrap();
    let mut r = Answer::new();
    w.n.unlink(which, None, &mut w.disk, &mut r);
    assert!(r.get().starts_with(b"Done."));
    w.sent.clear();
    w.pass(HOUR);
    assert!(w.sent.iter().all(|s| !s.3.ends_with('?')), "{:?}", w.sent);
    // Nor how to add somebody
    let mut w = casa();
    link(&mut w, 2, 5);
    has_app(&mut w, 1);
    assert!(w.overhears(&one, 0, false));
    assert_eq!(heard(&mut w, 1, 1, 5, (1, 3), &[7, 8, 9, 10]), 0);
    let (which, id) = (w.n.who(&[5; 32]).unwrap(), w.n.all().last().unwrap().id);
    assert!(w.n.introduce(which, id, &mut w.disk) && w.n.waiting == 2);
    r.clear();
    w.n.unlink(which, None, &mut w.disk, &mut r);
    w.sent.clear();
    w.pass(HOUR);
    assert_eq!(to(&w, 5), [""; 0]);
}

/// Bob's old phone has an app from before the queue, and his new one doesn't care.
#[test]
fn each_radio_has_an_app_of_its_own() {
    let mut w = casa();
    link(&mut w, 2, 5);
    has_app(&mut w, 5);
    asks(&mut w, 2, &[1, 0], 156);
    for tidy in [false, true] {
        if tidy {
            let mut new = Mem::default();
            assert!(w.n.compact(&mut w.disk, &mut new, u32::MAX));
            w.disk = new;
        }
        let unix = w.now.unix;
        w = World::room(w.disk);
        w.now.unix = unix;
        let end = w.n.all().count();
        assert!(w.overhears(&locked(2, 1, 3, 0x20 + tidy as u8 * 16), 1, true) && w.n.all().count() == end, "the old one");
        assert!(w.overhears(&locked(5, 1, 3, 0x20 + tidy as u8 * 16), 2, true) && w.n.all().count() == end + 1, "the new one");
        // Still only one entry for the account, and the app of the new one takes it
        let id = waiting(&mut w, 2)[0].0;
        assert_eq!(asks(&mut w, 5, &[&[11, 1][..], &var(id)].concat(), 156).take(2), [11, 1]);
    }
    // The radio whose app asked last comes first, also after a restart and after tidying
    let first = |w: &mut World| {
        let mut a = asks(w, 1, &[13, 1], 156);
        assert_eq!((a.u8(), a.u8()), (13, 2));
        a.take(32)[0]
    };
    // Also the first time, if it's the account's own radio and the other one is there
    let mut x = casa();
    link(&mut x, 2, 5);
    asks(&mut x, 2, &[1, 0, 1], 156);
    x.pass(HOUR);
    x.dm(5, "PING");
    assert_eq!(first(&mut x), 2);
    // Whoever gets the place of a radio that left didn't ask anything yet
    asks(&mut x, 5, &[1, 0, 1], 156);
    assert_eq!(first(&mut x), 5);
    let place = x.n.users.iter().position(|u| u.key == [5; 32]).unwrap() as u8;
    assert!(x.dm(5, "UNLINK").contains("Done"));
    assert!(x.n.save(&mut x.disk, b'A', &[&[place, 1], &[6; 32], &[0; 8]]) && x.n.users[1].last == 0);
    for who in [5, 2, 5, 2] {
        asks(&mut w, who, &[1, 0, 1], 156);
        let end = w.n.log_end;
        asks(&mut w, who, &[1, 0, 1], 156);
        assert_eq!((first(&mut w), w.n.log_end), (who, end));
        // Even if that one is off, and the other one is not
        w.n.silent(who - 1, 1, 60, &mut w.disk);
        w.dm(7 - who, "PING");
        assert_eq!(first(&mut w), who);
        let mut new = Mem::default();
        assert!(w.n.compact(&mut w.disk, &mut new, u32::MAX) && first(&mut w) == who);
        let unix = w.now.unix;
        w = World::room(if who == 5 { new } else { w.disk });
        w.now.unix = unix;
        assert_eq!(first(&mut w), who);
    }
    sound(&mut w);
}

/// A number that is too large must not pass for a smaller one, and if the chip doesn't work, the
/// app has to hear that nothing changed.
#[test]
fn have_only_counts_what_happened() {
    let mut w = casa();
    w.unreachable.insert(2);
    assert!(w.overhears(&locked(2, 1, 3, 0x20), 0, false));
    let id = w.n.last_id;
    assert!(id < 16 * 128);
    let too_large = [11, 1, id as u8 | 0x80, (id >> 7) as u8 | 0x80, 0x80, 0x80, 0x10];
    assert_eq!(asks(&mut w, 2, &too_large, 156).u8(), 255);
    assert!(w.n.numbered(id).is_some());
    has_app(&mut w, 2);
    w.disk.power = Some(0);
    let q = [&[11, 1][..], &var(id)].concat();
    assert_eq!(asks(&mut w, 1, &q, 156).take(2), [11, 0]);
    w.disk.power = None;
    assert_eq!(asks(&mut w, 1, &q, 156).take(2), [11, 1]);
}

/// Deleted ones make room first. Found by a review: posts went although there was space.
#[test]
fn what_is_deleted_makes_room_first() {
    let mut w = casa();
    for i in 0..MESSAGES as u32 {
        assert!(w.n.save(&mut w.disk, b'P', &[&(w.n.last_id + 1).to_le_bytes(), &[LOBBY, 0, NOBODY], &(w.now.unix + i).to_le_bytes(), b"day"]));
    }
    let gone: Vec<Message> = w.n.all().skip(100).take(MESSAGES / 64).copied().collect();
    for m in &gone {
        assert!(w.n.erase(m, &mut w.disk));
    }
    let (first, had) = (w.n.all().next().unwrap().id, w.n.all().count());
    for i in 0..gone.len() {
        assert!(w.n.save(&mut w.disk, b'P', &[&(w.n.last_id + 1).to_le_bytes(), &[LOBBY, 0, NOBODY], &w.now.unix.to_le_bytes(), b"new"]));
        assert_eq!((w.n.all().next().unwrap().id, w.n.all().count()), (first, had + i + 1));
    }
    // What comes and goes doesn't eat up the posts
    let posts = w.n.all().count();
    for _ in 0..MESSAGES {
        assert!(w.n.save(&mut w.disk, b'P', &[&(w.n.last_id + 1).to_le_bytes(), &[QUEUE_ROOM, 0, 1], &w.now.unix.to_le_bytes(), &[250; 60]]));
        let one = *w.n.all().last().unwrap();
        assert!(w.n.erase(&one, &mut w.disk));
    }
    assert!(w.n.all().count() + MESSAGES / 64 >= posts, "{posts} {}", w.n.all().count());
}

/// Rubbish for two people doesn't push out what others wrote, and doesn't wear out the chip.
#[test]
fn a_flood_hits_only_those_it_names() {
    let mut w = casa();
    // Many people, whose keys begin with 10, 11, 12 and so on
    let (first, people) = (w.n.user_count, 60u8);
    for i in 0..people {
        assert!(w.n.save(&mut w.disk, b'U', &[&[first + i, MEMBER], &[10 + i; 32], format!("p{i}").as_bytes()]));
    }
    let count = |w: &World| w.n.all().filter(|m| is_locked(m.room)).count();
    let say = |w: &mut World, to: u8, from: u8, i: u32| {
        let mut p = locked(to, from, 3, 0);
        p[30..34].copy_from_slice(&i.to_le_bytes());
        w.overhears(&p, 0, false)
    };
    w.unreachable.extend(1..=80);
    assert!(say(&mut w, 2, 1, 0));
    let real = w.n.last_id;
    // As many as fit in an hour, and then only for those who have just a few
    let end = w.n.log_end;
    let kept = (1..2_000).filter(|i| say(&mut w, 2, 3, *i)).count();
    assert_eq!((kept, count(&w)), (FAVOURS_HOUR as usize - 1, 1 + FAVOURS));
    assert_eq!((0..9).filter(|i| say(&mut w, 1, 2, *i)).count(), A_FEW);
    // Then only one for each two
    let more = (0..3_000u32).filter(|i| say(&mut w, 10 + (i / 6 % 59) as u8, 11 + (i / 6 % 59) as u8, *i)).count();
    assert!(more <= FAVOURS_HOUR as usize + 59 && w.n.log_end - end < 150_000, "{more}");
    assert!(say(&mut w, 1, 3, 1) && !say(&mut w, 1, 3, 2));
    // For days, for one after the other, until there is no place left. What Alice wrote is
    // the oldest of all, and stays
    let mut most = 0;
    for i in 0..people as u32 * 20 {
        if i % 150 == 0 {
            w.pass(HOUR);
        }
        let to = 10 + (i / 20) as u8;
        say(&mut w, to, 10 + (to - 9) % people, i);
        most = most.max(count(&w));
    }
    assert!(most == ALL_FAVOURS && w.n.numbered(real).is_some_and(|m| (m.from, m.to) == (0, 1)), "{most}");
    // Somebody new gets a place, from those who have the most
    w.pass(HOUR);
    assert!(say(&mut w, 3, 1, 1) && count(&w) == ALL_FAVOURS && w.n.numbered(real).is_some_and(|m| m.from == 0));
    // Everybody with everybody: at some point nobody gets any more in that hour
    w.pass(HOUR);
    let all = (0..60u32 * 60).filter(|i| i % 60 != i / 60 && say(&mut w, 10 + (i % 60) as u8, 10 + (i / 60) as u8, *i)).count();
    assert!(all <= FAVOURS_HOUR as usize * 3, "{all}");
    sound(&mut w);
}

/// If everybody has only one, the one more is what has to go.
#[test]
fn nobody_loses_their_only_one() {
    let mut w = casa();
    let first = w.n.user_count;
    let people = 60u8;
    for i in 0..people {
        assert!(w.n.save(&mut w.disk, b'U', &[&[first + i, MEMBER], &[10 + i; 32], format!("p{i}").as_bytes()]));
    }
    w.unreachable.extend(1..=80);
    // What is done already takes no place
    let mut done = Buf::new();
    assert!(unmarked(&[0; RECEIPTS + 2], &mut done));
    for _ in 0..MOST_DONE {
        let id = (w.n.last_id + 1).to_le_bytes();
        assert!(w.n.save(&mut w.disk, b'P', &[&id, &[QUEUE_ROOM | DONE | ON_RADIO, 0, 1], &w.now.unix.to_le_bytes(), done.get()]));
    }
    let places = |w: &World| w.n.all().filter(|m| is_locked(m.room) && m.room & DONE == 0).map(|m| m.id).collect::<Vec<_>>();
    let mut pairs = (0..people).flat_map(|a| (0..people).filter(move |b| *b != a).map(move |b| (10 + a, 10 + b)));
    let mut say = |w: &mut World| {
        let (to, from) = pairs.next().unwrap();
        w.overhears(&locked(to, from, 3, 0), 0, false)
    };
    for i in 0..ALL_FAVOURS {
        if i % 150 == 0 {
            w.pass(HOUR);
        }
        assert!(say(&mut w), "{i}");
    }
    let had = places(&w);
    assert_eq!(had.len(), ALL_FAVOURS);
    w.pass(HOUR);
    assert!((0..20).all(|_| !say(&mut w)));
    assert_eq!(places(&w), had);
    // But not for months, because it could all be rubbish
    w.pass(24 * HOUR);
    assert!((0..5).all(|_| say(&mut w)) && w.n.numbered(had[0]).is_none_or(|m| m.from == NOBODY));
    assert_eq!(places(&w).len(), ALL_FAVOURS);
}

/// One that no radio ever confirms doesn't keep the others waiting.
#[test]
fn locked_messages_take_turns() {
    for asked in [false, true] {
        let mut w = casa();
        w.unreachable.insert(2);
        w.pass(3 * HOUR);
        for i in 0..5u8 {
            assert!(w.overhears(&locked(2, 1, 2 + i as usize, i), 0, false));
            assert!(!asked || heard(&mut w, 1, 1, 0, (1, 2 + i), &[100 + i as u32]) == 0);
            w.pass(60_000);
        }
        w.pass(20 * HOUR);
        let kinds: std::collections::HashSet<_> = w.passed.iter().map(|p| p.2.len()).collect();
        assert_eq!(kinds.len(), 5, "{asked}");
    }
}

/// The minutes of the next tries are kept in 16 bits, and begin again after 45 days.
#[test]
fn waiting_works_for_months() {
    let mut w = casa();
    for start in [0, 65_400, 65_536, 200_000, 1 << 31] {
        let mut n = Box::new(Node::new());
        n.boot(&mut w.disk, 7);
        n.hall = true;
        n.now(start);
        for (locked, minutes) in [(true, 136), (false, 60), (true, 240), (false, 1)] {
            n.wait(1, locked, 20, minutes);
            assert!(n.waits(1, locked) && !n.waits(1, !locked) && n.failures(1, locked) == 15 && n.failures(1, !locked) == 0);
            let at = n.minute;
            // Never earlier, and at most one minute later
            n.now(at + minutes - 1);
            assert!(n.waits(1, locked), "{start} {minutes}");
            n.now(at + minutes + 1);
            assert!(!n.waits(1, locked), "{start} {minutes}");
            n.lives(1, true, &mut w.disk);
            // Locked messages were in vain although the radio was there, so this changes nothing
            assert_eq!((n.failures(1, locked), n.failures(1, !locked)), (if locked { STUCK } else { 0 }, 0));
            // Nobody calls the board for a while
            for gap in [300, 33_000, 65_600] {
                n.wait(1, locked, 1, minutes);
                n.now(n.minute + gap);
                assert!(!n.waits(1, locked), "{gap}");
            }
            n.wait(1, locked, 0, 0);
        }
    }
}

/// Each of them on both ways, also if there are two. Found by a review: with an even number of
/// messages each one only ever got the same way.
#[test]
fn every_locked_message_gets_both_ways() {
    for count in 1..=4u8 {
        let mut w = casa();
        w.unreachable.insert(2);
        for i in 0..count {
            assert!(w.overhears(&locked(2, 1, 2 + i as usize, i), 0, false));
        }
        w.pass(12 * HOUR);
        w.pass(100 * HOUR);
        for i in 0..count {
            let ways: HashSet<u8> = w.passed.iter().zip(&w.turns).filter(|(p, _)| p.2.len() == 4 + 16 * (2 + i as usize)).map(|(_, t)| *t).collect();
            assert_eq!(ways.len(), 2, "{i} of {count}");
        }
    }
}

/// The commands for texts know nothing about what is locked.
#[test]
fn my_last_message_is_a_text() {
    let mut w = casa();
    w.dm(1, "Soup at six");
    assert!(w.overhears(&locked(2, 1, 3, 1), 0, false));
    let last = w.dm(1, "D");
    assert!(last.contains("Soup at six"), "{last}");
}

/// The board heard only rubbish, and the real one when the app sent it once more. Found by a
/// review: the board used to throw away the real one.
#[test]
fn the_real_one_comes_after_the_rubbish() {
    let mut w = casa();
    let rubbish = |i: u8| {
        let mut p = locked(2, 1, 3, 0);
        p[30] = i;
        p
    };
    w.unreachable.insert(2);
    for i in 0..12 {
        assert!(w.overhears(&rubbish(i), 0, false));
        w.rubbish.push(rubbish(i));
    }
    let mine = [1, 2, 3, 4];
    assert_eq!(heard(&mut w, 1, 1, 20, (4, 3), &mine), 7);
    w.pass(30_000);
    let real = locked(2, 1, 3, 0x70);
    assert!(w.overhears(&real, 0, false));
    assert_eq!(heard(&mut w, 1, 1, 6, (1, 3), &mine), 0);
    // Both apps see one message in some tries, and the real one gets through
    assert_eq!(waiting(&mut w, 1).iter().filter(|m| m.4 == 1).count(), TRIES);
    w.unreachable.clear();
    w.passed.clear();
    w.pass(24 * HOUR);
    assert_eq!(w.passed.iter().filter(|p| p.2 == real).count(), 1);
    assert_eq!(waiting(&mut w, 1).iter().filter(|m| m.4 == 1).count(), 0, "the other tries go too");
}

/// The limits of a mailbox count for what apps asked for, too.
#[test]
fn a_full_mailbox_takes_no_locked_message() {
    let mut w = casa();
    w.unreachable.insert(2);
    let mut full = 0;
    for i in 0..MAILBOX as u32 + 20 {
        let mut p = locked(2, 1, 2, 0);
        p[25..29].copy_from_slice(&i.to_le_bytes());
        assert!(w.overhears(&p, 0, false));
        full += (heard(&mut w, 1, 1, 0, (1, 2), &[1_000 + i]) == 2) as usize;
        w.n.asked = [0; USERS];
        w.n.air = HALL_AIR_MAX;
        w.pass(6_000);
    }
    assert!(full >= 20 && w.n.mails_to(1) <= MAILBOX, "{full} {}", w.n.mails_to(1));
    // Without a place the app has to hear that
    assert!(w.overhears(&locked(2, 1, 3, 1), 0, false));
    assert_eq!(heard(&mut w, 1, 1, 0, (1, 3), &[4_000]), 2);
    // One place left, and eight that the app could mean. In the small version the limit for
    // one sender comes first
    let most = w.n.mails_to(1);
    let one = w.n.all().find(|m| is_locked(m.room) && m.room & ASKED_FOR > 0).copied().unwrap();
    assert!(w.n.erase(&one, &mut w.disk) && w.n.mails_to(1) == most - 1);
    for i in 0..8 {
        assert!(w.overhears(&locked(2, 1, 1, i), 0, false));
    }
    assert_eq!((heard(&mut w, 1, 1, 0, (8, 1), &[5_000]), w.n.mails_to(1)), (2, most), "not all of them");
}

/// Bytes from the air must not look like records of the log. Somebody could hide "I'm sysop"
/// in a packet, and hope that a part of the chip breaks.
#[test]
fn nothing_locked_looks_like_a_record() {
    let (mut coded, mut back) = (Buf::new(), Buf::new());
    for n in [16, 17, 100, 199, 200] {
        for kind in 0..6 {
            let raw: Vec<u8> = (0..n).map(|i| match kind { 0 => 0, 1 => MARK, 2 => i as u8, 3 => MARK - (i % 2) as u8, 4 => if i == n - 1 { MARK } else { 1 }, _ => if i == 0 { MARK } else { 254 } }).collect();
            assert!(unmarked(&raw, &mut coded) && !coded.get().contains(&MARK) && coded.get().len() == n + 1);
            assert!(marked(coded.get(), &mut back) && back.get() == raw, "{n} {kind}");
            // Whatever is on a broken chip
            for cut in 0..coded.n {
                marked(&coded.get()[cut..], &mut back);
                marked(&coded.get()[..cut], &mut back);
            }
        }
    }
    let mut w = casa();
    let end = w.n.log_end;
    let mut p = vec![2, 1];
    p.extend([MARK; 2 + 16 * 11]);
    assert!(w.overhears(&p, u32::MAX, false));
    let mut rec = vec![0; (w.n.log_end - end) as usize];
    w.disk.read(end, &mut rec);
    assert_eq!(rec.iter().filter(|b| **b == MARK).count(), 1, "only where the record begins");
    w.pass(2 * HOUR);
    assert_eq!(w.passed.iter().map(|x| x.2.clone()).collect::<Vec<_>>(), [p]);
    sound(&mut w);
}

/// Nobody picks it up, or somebody leaves.
#[test]
fn locked_messages_do_not_stay_for_good() {
    let mut w = casa();
    has_app(&mut w, 2);
    let start = w.now.unix;
    for (what, on_radio) in [(0x10, true), (0x40, false)] {
        assert!(w.overhears(&locked(2, 1, 4, what), what as u32, on_radio));
    }
    let after = |w: &World, days: u32| {
        let (mut n, mut disk, mut new) = (Box::new(Node::new()), w.disk.clone(), Mem::default());
        n.boot(&mut disk, 7);
        // Somebody writes now and then, so the board knows what day it is
        for d in (0..=days).step_by(20) {
            assert!(n.save(&mut disk, b'P', &[&(n.last_id + 1).to_le_bytes(), &[LOBBY, 0, NOBODY], &(start + d * 86_400).to_le_bytes(), b"day"]));
        }
        assert!(n.save(&mut disk, b'P', &[&(n.last_id + 1).to_le_bytes(), &[LOBBY, 0, NOBODY], &(start + days * 86_400).to_le_bytes(), b"today"]));
        assert!(n.compact(&mut disk, &mut new, u32::MAX));
        let mut n = Box::new(Node::new());
        n.boot(&mut new, 7);
        n.all().filter(|m| is_locked(m.room)).map(|m| m.room & ON_RADIO).collect::<Vec<_>>()
    };
    assert_eq!((after(&w, 29), after(&w, 31), after(&w, 89), after(&w, 91)), (vec![1, 0], vec![0], vec![0], vec![]));
    // Whoever leaves takes along what waits for them, and what they sent
    for who in [2u8, 1] {
        let mut x = World::room(w.disk.clone());
        x.now.unix += 60;
        let name: &[u8] = if who == 1 { b"alice" } else { b"bob" };
        let date = x.now.unix.to_le_bytes();
        assert_eq!(asks(&mut x, who, &[&[12][..], &date, name].concat(), 156).take(2), [12, 0]);
        x.pass(20_000);
        assert!(!x.n.all().any(|m| is_locked(m.room)), "{who}");
    }
}
