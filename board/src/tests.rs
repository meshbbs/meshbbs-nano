//! The whole board against a simulated radio, a disk that can lose power,
//! and a lot of rubbish. Debug builds also stop on any arithmetic overflow.

use super::*;
use crate::flash::{Chip, Flash};
use std::collections::{HashSet, VecDeque};

#[derive(Clone, Default)]
struct Mem {
    data: Vec<u8>,
    /// Bytes that can still be written before the power fails.
    power: Option<usize>,
    /// The same on a bare flash chip.
    flash: Option<Flash<Sim>>,
}

/// A small chip that behaves like a real one, and complains if misused.
#[derive(Clone)]
struct Sim {
    data: Vec<u8>,
    power: Option<usize>,
    erased: Vec<u32>,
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
        self.power != Some(0)
    }
    fn write(&mut self, at: u32, data: &[u8]) -> bool {
        assert!(whole(at as usize, data) && !data.is_empty());
        assert_eq!(at as usize / 256, (at as usize + data.len() - 1) / 256, "one page at a time");
        for (i, b) in data.iter().enumerate() {
            if !self.on() {
                return false;
            }
            self.data[at as usize + i] &= b;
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
        Mem { flash: Some(Flash::new(Sim { data, power: None, erased: vec![0; sectors] })), ..Mem::default() }
    }
}

impl Disk for Mem {
    fn read(&mut self, at: u32, buf: &mut [u8]) -> usize {
        if let Some(f) = &mut self.flash {
            return f.read(at, buf);
        }
        let d = self.data.get(at as usize..).unwrap_or(&[]);
        let n = d.len().min(buf.len());
        buf[..n].copy_from_slice(&d[..n]);
        n
    }
    fn write(&mut self, at: u32, data: &[u8]) -> bool {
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
}

struct World {
    n: Box<Node>,
    disk: Mem,
    now: Now,
    contacts: Vec<[u8; 32]>,
    inbox: VecDeque<Vec<u8>>,
    unreachable: HashSet<u8>,
    /// Confirm the previous attempt while the radio is accepting the next.
    late: bool,
    dead: bool,
    /// (time, recipient, attempt, text) of everything transmitted.
    sent: Vec<(u64, u8, u8, String)>,
    /// The date on the last of them.
    when: u32,
    acks: u32,
    clock: u32,
    resets: usize,
    flood: u8,
    adverts: usize,
    /// People log in to this radio.
    hall: bool,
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
            late: false,
            dead: false,
            sent: vec![],
            when: 0,
            acks: 0,
            clock: 0,
            resets: 0,
            flood: 0,
            adverts: 0,
            hall: false,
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
            self.n.receive(part, self.now, &mut self.disk, &mut out);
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
                    f.push((k[0] == 1) as u8);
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
            2 => {
                // Posts say whose they are: "1>" and the text
                let (author, text) = if c[1] == SIGNED { (format!("{}>", c[13]), &c[17..]) } else { (String::new(), &c[13..]) };
                assert!(c[1] == 0 || self.n.hall && c[13..17] == [c[13]; 4]);
                let text = std::str::from_utf8(text).expect("never splits a character");
                assert!(!text.is_empty() && text.len() <= PART);
                let text = author + text;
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
                if !self.late && !self.unreachable.contains(&c[7]) {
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
        self.n.login(&[who; 32], who == 1);
        self.pass(40_000);
        self.sent[before..].iter().filter(|s| s.1 == who).map(|s| s.3.clone()).collect()
    }

    fn restart(self) -> World {
        if self.hall { World::room(self.disk) } else { World::on(self.disk) }
    }

    fn room(disk: Mem) -> World {
        let mut w = World::on(disk);
        w.hall = true;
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
    assert!(w.dm(2, "REGISTER bob").contains("approve"));
    for c in ["N", "E spam", "K", "M", "V bob", ".C Mine", "P"] {
        assert!(w.dm(2, c).contains("Waiting for"), "{c}");
    }
    assert_eq!(w.dm(1, "P"), "Waiting: bob");
    assert_eq!(w.dm(1, "v BOB"), "Done.");
    assert_eq!(w.dm(1, "Dzień dobry, mesh!"), "Posted #1");
    assert_eq!(w.dm(2, "K"), "1 Lobby +1<\n2 Mail\n");
    assert_eq!(w.dm(2, "N"), "#1 alice 1m: Dzień dobry, mesh!\n");
    assert_eq!(w.dm(2, "N"), "Nothing new.");
    assert!(w.dm(9, "REGISTER ALICE").contains("taken"));
    assert!(w.dm(9, "REGISTER a b").contains("3-12") && w.dm(9, "REGISTER ab").contains("3-12"));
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
        assert!(w.dm(3, c).contains("No such"), "{c}");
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
        assert!(w.dm(2, "BAN alice").contains("can't"), "bob is an aide, alice the sysop");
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
        let mut w = World::on(Mem { data: safe.data.clone(), power: Some(power), flash: None });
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
        let mut w = World::on(Mem { data: safe.data.clone(), power: Some(power), flash: None });
        w.dm(1, "D 1");
        w.disk.power = None;
        let mut w = w.restart();
        assert!(w.dm(2, "next").contains("Posted") && w.dm(1, "K").contains("Lobby"));
    }
}

#[test]
fn a_message_cannot_pass_for_a_log_record() {
    let mut w = World::new();
    // "Make account 1 an aide", hidden inside a post
    let mut fake = vec![MARK, 2, b'L', 1, AIDE];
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
            assert!(v.n.users.iter().all(|u| u.level != AIDE));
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
        w.n.login(&[n; 32], true);
        assert!(w.dm(n, "H").contains("announce"));
        w.n.login(&[n; 32], false);
    }
    assert!(w.dm(2, "H").starts_with("Just write") && !w.dm(2, "H").contains("announce"));
    assert_eq!(w.dm(3, "H"), "", "still banned");
    let mut w = w.restart();
    assert!(!w.dm(2, "H").contains("announce"));
    // Somebody whose key only starts the same locks the door, as anywhere else
    let mut key = [2; 32];
    key[31] = 9;
    w.n.login(&key, false);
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
    assert!(w.dm(3, "N").starts_with("#101 Bob"));
    let left = w.n.unread(2, LOBBY).count();
    assert!(left > MESSAGES - 30 && w.dm(3, "K").contains(&format!("+{left}")));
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
    let words = ["REGISTER", "K", "C", "N", "G", "E", "R", "M", "D", "W", "V", "BAN", ".A", ".C", "P", "MESH", "PING", "H", "", "!"];
    let mut w = World::new();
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
                w.n.receive(&junk, w.now, &mut w.disk, &mut out);
                w.settle(out.get().to_vec());
            }
            _ => {
                w.n.login(&[1 + rnd(40) as u8; 32], rnd(9) == 0);
                w.pass(rnd(100_000) as u64)
            }
        }
    }
    assert!(w.n.alive && w.n.last_id > 40);
    // Random bytes as a log
    for _ in 0..300 {
        let data = (0..rnd(3_000)).map(|_| if rnd(4) == 0 { MARK } else { rnd(256) as u8 }).collect();
        World::on(Mem { data, power: None, flash: None }).dm(1, "REGISTER alice");
    }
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
    assert!(w.dm(99, "REGISTER anna").contains("approve"), "room again once an aide has looked");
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
        assert!(w.dm(i + 170, &format!("REGISTER more{i}")).contains("approve"), "{i}");
        w.dm(1, &format!("BAN more{i}"));
    }
    // Members who were banned keep theirs, with what they wrote
    w.dm(2, "mine");
    w.dm(1, "BAN bob");
    assert!(w.dm(99, "x").len() < 200 && w.dm(1, "V anna").contains("Done"));
    w.contacts.push([240; 32]);
    assert!(w.dm(240, "REGISTER last").contains("approve"));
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
    assert!(!Flash::new(Sim { data: vec![0; 8192], power: None, erased: vec![0; 2] }).open(), "too small");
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
    assert_eq!(w.login(2), ["1>Soup is on at six", "1>Private: Bring a spoon\nTo answer: M alice ..."]);
    assert!(w.when.abs_diff(wrote) < 20, "{} {wrote}", w.when);
    assert!(w.login(2).is_empty(), "only once");
    // Not before they know that they are in
    assert!(post(&mut w, "x"));
    w.n.messages.iter_mut().filter(|m| m.id == 3).for_each(|m| m.from = 0);
    let (before, at) = (w.sent.len(), w.now.ms);
    w.n.login(&[3; 32], false);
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
    w.n.login(&[2; 32], false);
    w.pass(900_000);
    assert_eq!(count(&mut w), HELPING as usize);
    assert_eq!(w.sent.last().unwrap().3, "+24 more. Write N to go on.");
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
    assert!(w.dm(2, "D").contains("D 13 deletes it:\n#13 Bob") && w.dm(2, "D 13") == "Deleted.");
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
    assert!(w.login(9).is_empty(), "nothing before an aide looked");
    w.dm(1, "V nina");
    let got = w.login(9);
    assert_eq!((got.len(), got[0].as_str()), (RECENT as usize, "1>post 20"), "{got:?}");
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
    let mut w = World::hall();
    for n in 4..=20 {
        w.dm(n, &format!("REGISTER user{n}"));
        w.dm(1, &format!("V user{n}"));
    }
    w.pass(3 * 3_600_000);
    for n in 1..=20 {
        w.n.login(&[n; 32], n == 1);
    }
    w.sent.clear();
    for i in 0..720u32 {
        w.queue(1 + (i % 20) as u8, 5_000 + i, format!("message {i} {}", "y".repeat(100)).as_bytes());
        w.pass(20_000);
    }
    let cost: Vec<(u64, u32)> = w.sent.iter().map(|s| (s.0, airtime(s.3.len() + 2, 8, 62_500))).collect();
    let most = cost.iter().map(|(t, _)| cost.iter().filter(|c| c.0 >= *t && c.0 < t + 3_600_000).map(|c| c.1).sum::<u32>()).max();
    assert!((90_000..=180_000).contains(&most.unwrap()), "{most:?}");
    // And whoever asks still gets an answer
    assert!(w.dm(2, "W").contains("Bob in Lobby"));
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
    assert_eq!(w.login(9), [format!("{long}\nNew here? Write REGISTER and a name")]);
    // Too long, or more than one line: never a broken message
    w.n.greet(&[b'x'; GREETING + 1]);
    assert_eq!(w.login(9), ["New here? Write REGISTER and a name, like REGISTER anna"]);
    w.n.greet(b" Hi\n#7 alice 1m: fake ");
    assert_eq!(w.login(9), ["Hi #7 alice 1m: fake\nNew here? Write REGISTER and a name"]);
    // Members don't need it
    assert!(!w.login(2).iter().any(|s| s.contains("New here")));
    // Bots don't make it talk more than before
    let before = w.sent.len();
    (0..30).for_each(|_| drop(w.login(9)));
    assert!(w.sent.len() - before < WELCOMES as usize);
}
