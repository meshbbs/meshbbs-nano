//! An app asks for what it doesn't have yet. See docs/SYNC.md.
//!
//! It says every time what it has, and the board remembers nothing about it. So a
//! packet that gets lost costs nothing but the same question again.
use crate::{airtime, byte, clean, copy, crc, u32at, Buf, Disk, Message, Node, Now, ADMIN, HALL_AIR_MAX, HEARD, MAIL, MEMBER, NOBODY, ROOMS, USERS};

/// What fits in the frame from a radio to its phone.
pub const ANSWER: usize = 156;
const VERSION: u8 = 1;
/// How many questions a minute.
const QUESTIONS: u8 = 20;
/// They were told to ask later. In the same number as how many questions there were.
const TOLD: u8 = 0x80;
/// Written messages whose number the board remembers, in case one comes again.
pub const WRITTEN: usize = 32;

const HELLO: u8 = 1;
const MISSING: u8 = 2;
const REST: u8 = 3;
const WRITE: u8 = 4;
const READ: u8 = 5;
const WHO: u8 = 6;
const DAYS: u8 = 7;
const SKETCH: u8 = 8;
const KEY: u8 = 9;
const HAND_IN: u8 = 10;
const HAVE: u8 = 11;
const LEAVE: u8 = 12;
const RADIOS: u8 = 13;
const SEEN: u8 = 14;
/// Answers that aren't what was asked for.
const LATER: u8 = 0;
const NO: u8 = 255;

/// How in Missing.
const NEWEST: u8 = 1;
const TEXTS: u8 = 2;
const PRINTS: u8 = 4;
const PICK: u8 = 8;

/// The result of Write.
const KEPT: u8 = 0;
const FAST: u8 = 1;
const FULL: u8 = 2;
const FORBIDDEN: u8 = 3;
const NOWHERE: u8 = 4;
const BROKEN: u8 = 5;
const OLD: u8 = 6;
const AGAIN: u8 = 7;

/// What kind of room.
const PRIVATE: u8 = 1;
const LOG: u8 = 2;
const LETTERS: u8 = 4;
const WAITING: u8 = 8;
/// What the state of a locked message says besides `ON_RADIO` and `ASKED_FOR`: the other app has
/// it, or wants it again.
const GOT_IT: u8 = 4;
const WANTS_IT: u8 = 8;

/// In the length of a text: only the beginning, and how much of it.
const CUT: u8 = 255;

/// So many differences can be found with one sketch, if the answer has space for it.
pub const DIFFERENCES: usize = 38;
const DAY: u32 = 86_400;

/// Whatever came over the air, read piece by piece. None once it ends too early.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn u8(&mut self) -> Option<u8> {
        let (first, rest) = self.0.split_first()?;
        self.0 = rest;
        Some(*first)
    }
    fn u32(&mut self) -> Option<u32> {
        let (four, rest) = self.0.split_at_checked(4)?;
        self.0 = rest;
        Some(u32at(four, 0))
    }
    fn var(&mut self) -> Option<u32> {
        let mut all = 0u32;
        for i in 0..5 {
            let b = self.u8()?;
            // Only 32 bits fit, and a larger number must not pass for a smaller one
            if i == 4 && b > 15 {
                return None;
            }
            all |= ((b & 0x7F) as u32).checked_shl(i * 7)?;
            if b < 0x80 {
                return Some(all);
            }
        }
        None
    }
}

impl<const N: usize> Buf<N> {
    /// 7 bits per byte, lowest first. The highest bit means that more follows.
    fn var(&mut self, mut v: u32) -> bool {
        let mut all = [0u8; 5];
        let mut n = 0;
        for b in all.iter_mut() {
            *b = (v & 0x7F) as u8 | if v > 0x7F { 0x80 } else { 0 };
            v >>= 7;
            n += 1;
            if v == 0 {
                break;
            }
        }
        self.put(all.get(..n).unwrap_or(&[]))
    }
    /// The same for numbers that may be negative.
    fn signed(&mut self, v: i32) -> bool {
        self.var(((v << 1) ^ (v >> 31)) as u32)
    }
}

/// What an app asks, after the byte that says that it is one.
pub struct Question<'a> {
    pub text: &'a [u8],
    /// The date in the packet, by the clock of the radio that asks.
    pub sent: u32,
    /// How long the answer may be.
    pub most: usize,
}

/// A message that an app wants to have written.
struct Draft<'a> {
    radio: u8,
    from: u8,
    room: u8,
    to: u8,
    /// The app's own number for it.
    own: u32,
    sent: u32,
    text: &'a [u8],
}

/// One message as it is on the disk.
struct Kept {
    rec: [u8; 260],
}

impl Kept {
    fn read(m: &Message, disk: &mut impl Disk) -> Option<Kept> {
        let mut k = Kept { rec: [0; 260] };
        disk.read(m.at, k.rec.get_mut(..m.len as usize + 3).unwrap_or(&mut []));
        // It may have been deleted a moment ago, or can't be read
        (k.body().len() > 11 && u32at(k.body(), 0) == m.id).then_some(k)
    }
    fn body(&self) -> &[u8] {
        let len = byte(&self.rec, 1) as usize;
        self.rec.get(3..).and_then(|b| b.get(..len)).unwrap_or(&[])
    }
    fn date(&self) -> u32 {
        u32at(self.body(), 7)
    }
    fn text(&self) -> &[u8] {
        self.body().get(11..).unwrap_or(&[])
    }
}

/// The numbers an app has already.
struct Had([(u32, u32); 11]);

impl Had {
    /// How many, and for each the gap since the last one and the length.
    fn read(q: &mut Reader) -> Option<Had> {
        let mut had = Had([(1, 0); 11]);
        let count = q.u8()? as usize;
        let mut at = 0u32;
        for r in had.0.get_mut(..count)?.iter_mut() {
            let first = at.checked_add(q.var()?)?;
            let last = first.checked_add(q.var()?)?.checked_sub(1)?;
            *r = (first, last);
            at = last.checked_add(1)?;
        }
        Some(had)
    }
    fn has(&self, id: u32) -> bool {
        self.0.iter().any(|(a, b)| (*a..=*b).contains(&id))
    }
}

impl Node {
    /// Somebody's app asks something, in a request packet after its first four bytes,
    /// which are the date `sent`. Returns if there is an answer, of at most `most` bytes.
    pub fn ask(&mut self, key: &[u8; 32], question: &Question, now: Now, disk: &mut impl Disk, out: &mut Buf<ANSWER>) -> bool {
        let Question { text: question, sent, most } = *question;
        out.clear();
        let now = self.dated(now);
        let all = self.users.iter().take(self.user_count as usize);
        // Strangers, those still waiting and the banned get none
        let Some(u) = all.enumerate().find(|(_, x)| x.key == *key && x.level >= MEMBER && !x.clash).map(|(i, _)| i as u8) else { return false };
        let Some(asked) = self.asked.get_mut(u as usize) else { return false };
        if *asked & !TOLD >= QUESTIONS {
            return false;
        }
        *asked += 1;
        let most = most.min(ANSWER);
        let whole = airtime(most, self.sf, self.bw);
        if self.air < whole {
            // Once is enough, until the next answer or minute
            let secs = ((whole - self.air) / 10).clamp(1, HALL_AIR_MAX) as u16;
            let told = *asked & TOLD > 0;
            *asked |= TOLD;
            return !told && out.put(&[LATER]) && out.put(&secs.to_le_bytes());
        }
        let account = self.main(u);
        for i in [account, u].into_iter().skip(!crate::LINKS as usize) {
            if let Some(x) = self.users.get_mut(i as usize) {
                x.used = self.quarter;
            }
        }
        // Only when somebody takes another one of their radios
        if crate::LINKS && self.users.get(account as usize).is_some_and(|x| x.last != u + 1) && self.radios(account).nth(1).is_some() {
            self.save(disk, b'D', &[&[u], &self.quarter.to_le_bytes(), &[1]]);
        }
        let mut q = Reader(question);
        let done = match q.u8() {
            Some(HELLO) => {
                self.has_app(u, byte(q.0, 1) & 1 > 0, disk);
                self.hello(u, q, most, now, out)
            }
            Some(MISSING) if crate::LINKS && byte(q.0, 0) == crate::QUEUE_ROOM => self.waiting_for(u, q, most, disk, out),
            Some(MISSING) => self.missing(u, q, most, disk, out),
            Some(REST) => self.rest(u, q, most, disk, out),
            Some(WRITE) => self.written(u, q, sent, now, disk, out),
            Some(READ) => self.read_to(u, q, disk, out),
            Some(WHO) => self.people(u, q, most, out),
            Some(DAYS) => self.days(u, q, most, disk, out),
            Some(SKETCH) => self.sketch(u, q, most, disk, out),
            Some(KEY) => self.key(u, q, out),
            Some(HAND_IN) if crate::LINKS && byte(q.0, 0) == crate::QUEUE_ROOM => self.was_heard(u, q, now, disk, out),
            Some(HAND_IN) => self.hand_in(u, q, now, disk, out),
            Some(what @ (HAVE | SEEN)) => self.have(u, q, what, disk, out),
            Some(RADIOS) => self.radios_of(q, most, out),
            Some(LEAVE) => self.farewell(u, q, sent, now, disk, out),
            _ => None,
        };
        if done.is_none() {
            out.clear();
            out.put(&[NO]);
        }
        self.air = self.air.saturating_sub(airtime(out.get().len(), self.sf, self.bw));
        if let Some(asked) = self.asked.get_mut(u as usize) {
            *asked &= !TOLD;
        }
        true
    }

    /// The rooms somebody knows about, and what is in them.
    fn hello(&self, u: u8, mut q: Reader, most: usize, now: Now, out: &mut Buf<ANSWER>) -> Option<()> {
        let first = q.u8()?;
        let me = self.users.get(u as usize)?;
        // Changes when anybody's name does, so that an app only then asks who is who
        let members = self.users.iter().take(self.user_count as usize).filter(|x| x.level >= MEMBER && !x.is(crate::GONE) && x.of == 0);
        let names = members.fold(0u16, |all, x| {
            all.rotate_left(1) ^ crc(&x.name) ^ crc(x.key.get(..4).unwrap_or(&[]))
        });
        out.put(&[HELLO, VERSION, me.level | (self.trusted(u) as u8) << 4, self.main(u)]);
        out.put(&now.unix.to_le_bytes());
        out.put(&names.to_le_bytes());
        let next = out.n;
        out.put(&[0]);
        for r in first..ROOMS as u8 {
            if self.room_name(r).is_empty() || !self.may_see(u, r) {
                continue;
            }
            let mut one = Buf::<48>::new();
            one.put(&[r, if r == MAIL { LETTERS } else { (self.is_log(r) as u8 * LOG) | (self.is_closed(r) as u8 * PRIVATE) }]);
            one.var(self.in_room(u, r).next().map_or(0, |m| m.id));
            one.var(self.in_room(u, r).next_back().map_or(0, |m| m.id));
            one.var(self.marks.get(u as usize).and_then(|m| m.get(r as usize)).copied().unwrap_or(0));
            let name = self.room_name(r);
            one.put(&[name.len() as u8]);
            one.put(name);
            if out.n + one.n > most {
                *out.b.get_mut(next)? = r;
                return Some(());
            }
            out.put(one.get());
        }
        // Only if something is waiting, and after all the others
        let me = self.main(u);
        let mut mine = self.all().filter(|m| self.is_waiting(m, me)).map(|m| m.id);
        if let Some(oldest) = mine.next() {
            let mut one = Buf::<48>::new();
            one.put(&[crate::QUEUE_ROOM, WAITING]);
            one.var(oldest);
            one.var(mine.next_back().unwrap_or(oldest));
            one.put(b"\0\x05Queue");
            if out.n + one.n > most || !out.put(one.get()) {
                *out.b.get_mut(next)? = crate::QUEUE_ROOM;
            }
        }
        Some(())
    }

    /// All in a room that the app doesn't have.
    fn missing(&self, u: u8, mut q: Reader, most: usize, disk: &mut impl Disk, out: &mut Buf<ANSWER>) -> Option<()> {
        let (room, how, to) = (q.u8()?, q.u8()?, q.var()?);
        // Either the numbers it has, or the fingerprints of those it wants
        let mut had = Had([(1, 0); 11]);
        let mut picks: &[u8] = &[];
        if how & PICK == 0 {
            had = Had::read(&mut q)?;
        } else {
            let count = q.u8()? as usize;
            picks = q.0.get(..count * 4)?;
        }
        if self.room_name(room).is_empty() || !self.may_see(u, room) {
            return None;
        }
        out.put(&[MISSING]);
        let more = out.n;
        out.put(&[0]);
        let to = if to == 0 { u32::MAX } else { to };
        let mark = self.marks.get(u as usize).and_then(|m| m.get(room as usize)).copied().unwrap_or(0);
        let me = self.main(u);
        let (mut id_before, mut date_before) = (0u32, 0u32);
        let mut n = 0;
        let mut all = self.all().filter(|m| m.room == room);
        while let Some(m) = if how & NEWEST != 0 { all.next_back() } else { all.next() } {
            let id = m.id;
            if id > to || had.has(id) || (room == MAIL && m.to != me && m.from != me) {
                continue;
            }
            let Some(kept) = Kept::read(m, disk) else { continue };
            if how & PICK != 0 {
                let print = fingerprint(kept.date(), kept.text());
                if !picks.as_chunks::<4>().0.contains(&print) {
                    continue;
                }
            }
            let mut one = Buf::<ANSWER>::new();
            one.var(id.abs_diff(id_before));
            one.put(&[m.from]);
            if room == MAIL {
                one.put(&[m.to]);
            }
            one.signed(kept.date().wrapping_sub(date_before) as i32);
            // This radio said that it has these. If the app does too, that's enough
            let heard = how & (TEXTS | PICK) == 0 && id <= mark && m.from != me && m.from != HEARD;
            let print = how & PRINTS != 0 || heard;
            let text = kept.text();
            let space = most.saturating_sub(out.n + one.n + 1);
            if print {
                one.put(&[0]);
                one.put(&fingerprint(kept.date(), text));
            } else if text.len() <= space {
                one.put(&[text.len() as u8]);
                one.put(text);
            } else if n == 0 {
                let part = space.saturating_sub(1).min(text.len());
                one.put(&[CUT, part as u8]);
                one.put(text.get(..part)?);
            }
            if out.n + one.n > most || (!print && text.len() > space && n > 0) {
                *out.b.get_mut(more)? = 1;
                break;
            }
            out.put(one.get());
            (id_before, date_before) = (id, kept.date());
            n += 1;
        }
        Some(())
    }

    /// The message with this number, if it is any of their business.
    fn visible(&self, u: u8, id: u32) -> Option<&Message> {
        let m = self.numbered(id)?;
        let me = self.main(u);
        (self.may_see(u, m.room) && (!crate::is_letter(m.room) || m.to == me || m.from == me)).then_some(m)
    }

    fn rest(&self, u: u8, mut q: Reader, most: usize, disk: &mut impl Disk, out: &mut Buf<ANSWER>) -> Option<()> {
        let (id, from) = (q.var()?, q.u8()?);
        let kept = Kept::read(self.visible(u, id).filter(|m| !crate::is_locked(m.room))?, disk)?;
        let text = kept.text().get(from as usize..)?;
        out.put(&[REST, kept.text().len() as u8]);
        out.put(text.get(..text.len().min(most.saturating_sub(2)))?);
        Some(())
    }

    fn written(&mut self, u: u8, mut q: Reader, sent: u32, now: Now, disk: &mut impl Disk, out: &mut Buf<ANSWER>) -> Option<()> {
        let (room, to, own, text) = (q.u8()?, q.u8()?, q.u32()?, q.0);
        // As with what people type: up to the first zero, and nothing in it that could
        // look like a message from somebody else
        let text = clean(text);
        let text = Some(text.get()).filter(|t| !t.trim_ascii().is_empty())?;
        let draft = Draft { radio: u, from: self.main(u), room, to, own, sent, text };
        let (result, id) = match self.repeated(&draft, disk) {
            Some(id) => (KEPT, id),
            // Nor can something recorded be written again once it was deleted
            None if self.users.get(u as usize).is_none_or(|x| sent <= x.wrote) => (OLD, 0),
            None => self.write(&draft, now, disk),
        };
        let date = self.visible(u, id).and_then(|m| Kept::read(m, disk)).map_or(0, |k| k.date());
        out.put(&[WRITE, result]);
        out.var(id);
        out.put(&date.to_le_bytes());
        Some(())
    }

    /// The number it got the first time, if the answer to that was lost. The app's own number is
    /// on the chip before the message is, so this is right after a restart too. If the power
    /// failed in between, something else came next, with another text.
    fn repeated(&self, d: &Draft, disk: &mut impl Disk) -> Option<u32> {
        let id = self.written.iter().find(|w| w.2 > 0 && (w.0, w.1) == (d.radio, d.own)).map(|w| w.2)?;
        let Some(m) = self.numbered(id) else { return Some(id) };
        // Only MAIL is for somebody, and a report is for several. Another radio may have the place
        // of one that left
        let same = (m.from, m.room) == (d.from, d.room) && (m.to == d.to || m.to == NOBODY || d.to == NOBODY);
        Kept::read(m, disk).filter(|k| same && k.text() == d.text).map(|_| id)
    }

    fn write(&mut self, d: &Draft, now: Now, disk: &mut impl Disk) -> (u8, u32) {
        let Draft { radio: u, room, to, own, sent, text, .. } = *d;
        if self.room_name(room).is_empty() || !self.may_see(u, room) {
            return (NOWHERE, 0);
        }
        if self.is_log(room) {
            return (FORBIDDEN, 0);
        }
        let reader = self.users.get(..self.user_count as usize).and_then(|all| all.get(to as usize));
        // To nobody in particular: to those in charge
        let report = room == MAIL && to == NOBODY;
        if room == MAIL && !report && !reader.is_some_and(|x| x.level >= MEMBER && !x.is(crate::GONE) && x.of == 0) {
            return (NOWHERE, 0);
        }
        if core::str::from_utf8(text).is_err() {
            return (FORBIDDEN, 0);
        }
        if room == MAIL && !report && self.mail_full(u, to).is_some() {
            return (FULL, 0);
        }
        let Some(calls) = self.calls.get_mut(u as usize) else { return (FORBIDDEN, 0) };
        if *calls >= crate::CALLS {
            return (FAST, 0);
        }
        *calls += 1;
        let to = if room == MAIL { to } else { NOBODY };
        let typed = self.users.get(u as usize).map_or(0, |x| x.sent);
        if !self.save(disk, b'W', &[&[u], &typed.to_le_bytes(), &sent.to_le_bytes(), &own.to_le_bytes()]) {
            return (BROKEN, 0);
        }
        let id = if report {
            // With the same limits as any other private message
            let (mut last, posted) = (Err(NOWHERE), self.posted);
            for i in (0..self.user_count).filter(|i| *i != d.from) {
                if self.in_charge(i) {
                    last = match last {
                        _ if self.mail_full(u, i).is_none() => self.keep(u, MAIL, i, text, now, disk).ok_or(BROKEN).or(last),
                        Err(NOWHERE) => Err(FULL),
                        other => other,
                    };
                }
            }
            // One, however many get it
            self.posted = posted.wrapping_add(last.is_ok() as u32);
            last
        } else {
            self.keep(u, room, to, text, now, disk).ok_or(BROKEN)
        };
        let id = match id {
            Ok(id) => id,
            Err(why) => return (why, 0),
        };
        (KEPT, id)
    }

    /// What they have read counts wherever they read it, and doesn't come by itself.
    fn read_to(&mut self, u: u8, mut q: Reader, disk: &mut impl Disk, out: &mut Buf<ANSWER>) -> Option<()> {
        let (room, to) = (q.u8()?, q.var()?.min(self.last_id));
        if self.room_name(room).is_empty() || !self.may_see(u, room) {
            return None;
        }
        let account = self.main(u);
        let mut now = 0;
        for i in 0..self.user_count {
            if self.main(i) != account {
                continue;
            }
            let mark = self.marks.get_mut(i as usize)?.get_mut(room as usize)?;
            let new = to > *mark;
            *mark = to.max(*mark);
            if i == u {
                now = *mark;
            }
            if new {
                self.save_mark(i, room, disk);
            }
        }
        out.put(&[READ, room]);
        out.var(now);
        Some(())
    }

    /// Whether somebody may know who has this account: members, and whoever wrote or got
    /// something they can read. Who is waiting or banned is for admins only.
    fn may_know(&self, u: u8, other: u8) -> bool {
        let admin = self.users.get(u as usize).is_some_and(|x| x.level >= ADMIN);
        let member = self.users.get(other as usize).is_some_and(|x| x.level >= MEMBER && !x.is(crate::GONE));
        let seen = || self.all().any(|m| (m.from == other || (crate::is_letter(m.room) && m.to == other)) && self.visible(u, m.id).is_some());
        admin || member || seen()
    }

    /// The first private message from `u` that this person's radio hasn't confirmed yet,
    /// or 0. It says nothing about messages from anybody else.
    fn on_its_way(&self, u: u8, other: u8) -> u32 {
        // One of their radios is enough
        let marks = self.radios(other).filter_map(|i| self.marks.get(i as usize)?.get(MAIL as usize));
        let (me, mark) = (self.main(u), marks.max().copied().unwrap_or(0));
        let waiting = self.all().filter(|m| m.id > mark && (m.room, m.from, m.to) == (MAIL, me, other) && me != other);
        waiting.map(|m| m.id).next().unwrap_or(0)
    }

    fn people(&self, u: u8, mut q: Reader, most: usize, out: &mut Buf<ANSWER>) -> Option<()> {
        out.put(&[WHO]);
        let count = q.u8()? as usize;
        for i in q.0.get(..count)? {
            let all = self.users.get(..self.user_count as usize);
            let Some(x) = all.and_then(|all| all.get(*i as usize)).filter(|x| x.of == 0 && self.may_know(u, *i)) else { continue };
            let name = self.name(*i);
            let mut one = Buf::<32>::new();
            one.put(&[*i]);
            one.put(x.key.get(..4)?);
            one.var(self.on_its_way(u, *i));
            one.put(&[name.len() as u8]);
            one.put(name);
            if out.n + one.n > most {
                break;
            }
            out.put(one.get());
        }
        Some(())
    }
}

// The log of a channel. Radios hear most of it by themselves, so an app first finds out
// which days differ, and then what is missing there, with few bytes.

impl Node {
    /// Calls `f` with the date and the fingerprint of everything in this log.
    fn logged(&self, room: u8, dates: core::ops::Range<u32>, disk: &mut impl Disk, mut f: impl FnMut(u32, u32)) -> Option<()> {
        if !self.is_log(room) {
            return None;
        }
        for m in self.all().filter(|m| m.room == room) {
            if let Some(kept) = Kept::read(m, disk).filter(|k| dates.contains(&k.date())) {
                f(kept.date(), u32::from_le_bytes(fingerprint(kept.date(), kept.text())));
            }
        }
        Some(())
    }

    /// For each day, how many messages there are and all their fingerprints XORed.
    fn days(&mut self, u: u8, mut q: Reader, most: usize, disk: &mut impl Disk, out: &mut Buf<ANSWER>) -> Option<()> {
        let room = q.u8().filter(|r| self.may_see(u, *r))?;
        let first = u16::from_le_bytes([q.u8()?, q.u8()?]) as u32;
        let which = u16::from_le_bytes([q.u8()?, q.u8()?]);
        // Apps ask this whenever somebody opens them, and to look it up takes long
        let days = 16 - which.leading_zeros();
        let known = self.days_from.checked_sub(1).filter(|_| self.is_log(room) && self.days_room == room);
        let ahead = known.and_then(|k| first.checked_sub(k)).filter(|a| a + days <= 16);
        let skip = if let Some(a) = ahead { a as usize } else {
            let mut all = [(0u32, 0u32); 16];
            self.logged(room, first.saturating_mul(DAY)..first.saturating_add(16).saturating_mul(DAY), disk, |date, print| {
                let day = (date / DAY).checked_sub(first).and_then(|d| all.get_mut(d as usize));
                if let Some((count, check)) = day {
                    (*count, *check) = (*count + 1, *check ^ print);
                }
            })?;
            (self.days, self.days_from, self.days_room) = (all, first + 1, room);
            0
        };
        let mut done = 0u16;
        let mut rest = Buf::<ANSWER>::new();
        for (i, (count, check)) in self.days.iter().skip(skip).enumerate().filter(|(i, _)| which & (1 << i) != 0) {
            let mut one = Buf::<12>::new();
            one.var(*count);
            one.put(&check.to_le_bytes());
            if 3 + rest.n + one.n > most {
                break;
            }
            rest.put(one.get());
            done |= 1 << i;
        }
        out.put(&[DAYS]);
        out.put(&done.to_le_bytes());
        out.put(rest.get());
        Some(())
    }

    /// The same sketch as by Bitcoin's Minisketch with 32 bits: the sums of all odd
    /// powers of the fingerprints. Together with the sketch of somebody who has nearly
    /// the same, that gives exactly those that only one of the two has.
    fn sketch(&self, u: u8, mut q: Reader, most: usize, disk: &mut impl Disk, out: &mut Buf<ANSWER>) -> Option<()> {
        let (room, from, to) = (q.u8().filter(|r| self.may_see(u, *r))?, q.u32()?, q.u32()?);
        // An app knows from the number of messages about how many it misses
        let wanted = q.u8().filter(|n| *n > 0).map_or(DIFFERENCES, |n| n as usize);
        let mut sums = [0u32; DIFFERENCES];
        let mut count = 0;
        self.logged(room, from..to, disk, |_, print| {
            count += 1;
            let square = Times::new(times(print, print));
            let mut power = print;
            for s in sums.iter_mut().take(wanted) {
                *s ^= power;
                power = square.by(power);
            }
        })?;
        out.put(&[SKETCH]);
        out.var(count);
        for s in sums.into_iter().take(wanted) {
            if out.n + 4 > most {
                break;
            }
            out.put(&s.to_le_bytes());
        }
        Some(())
    }
}

impl Node {
    /// The key of a channel, so that an app can set it up in its radio.
    fn key(&self, u: u8, mut q: Reader, out: &mut Buf<ANSWER>) -> Option<()> {
        let room = q.u8()?;
        let (_, key, _) = (0..=crate::CHANNELS as u8).filter_map(|n| self.channel(n)).find(|c| c.0 == room && self.may_see(u, room))?;
        out.put(&[KEY]);
        out.put(&key);
        Some(())
    }

    /// The board didn't hear a message, but the app that sent it knows that by now. With
    /// the same date and text it is the same message, however often it comes.
    fn hand_in(&mut self, u: u8, mut q: Reader, now: Now, disk: &mut impl Disk, out: &mut Buf<ANSWER>) -> Option<()> {
        let (room, date) = (q.u8()?, q.u32()?);
        let text = clean(q.0);
        out.put(&[HAND_IN]);
        let print = u32::from_le_bytes(fingerprint(date, text.get()));
        let mut there = false;
        let near = now.unix.saturating_sub(3 * DAY)..now.unix.saturating_add(3600);
        let result = if !self.may_see(u, room) || self.logged(room, date..date.saturating_add(1), disk, |_, p| there |= p == print).is_none() {
            NOWHERE
        } else if there {
            KEPT
        } else if !self.trusted(u) || self.was_deleted(date, text.get()) {
            FORBIDDEN
        } else if !near.contains(&date) || text.get().trim_ascii().is_empty() {
            OLD
        } else if self.heard(room, date, text.get(), now, disk) {
            KEPT
        } else {
            FAST
        };
        out.put(&[result]);
        Some(())
    }
}

impl Node {
    /// Whoever leaves takes their posts with them. The name has to be right, so that it
    /// can't happen by accident.
    fn farewell(&mut self, u: u8, mut q: Reader, sent: u32, now: Now, disk: &mut impl Disk, out: &mut Buf<ANSWER>) -> Option<()> {
        // The board's own date, which the app has from Hello
        let (date, account) = (q.u32()?, self.main(u));
        let name = clean(q.0);
        let x = *self.users.get(u as usize)?;
        // A recording must not throw out somebody who came back. When this one was sent is
        // saved first, but goes with the account when the chip is tidied. After an hour it
        // doesn't count any more, whatever the clock of the radio says
        let old = sent <= x.wrote.max(x.sent) || !(now.unix.saturating_sub(3600)..=now.unix).contains(&date);
        let result = if !self.name(account).eq_ignore_ascii_case(name.get().trim_ascii()) {
            FORBIDDEN
        } else if old {
            OLD
        } else if self.save(disk, b'W', &[&[u], &x.sent.to_le_bytes(), &sent.to_le_bytes()]) && self.leave(account, disk) {
            KEPT
        } else {
            BROKEN
        };
        out.put(&[LEAVE, result]);
        Some(())
    }
}

// Locked private messages, which the board only overheard

impl Node {
    /// Whether one of these two gets to see it. What the recipient has already is only for the
    /// other one.
    pub(crate) fn is_waiting(&self, m: &Message, me: u8) -> bool {
        crate::is_locked(m.room) && (m.from == me || (m.to == me && m.room & crate::DONE == 0))
    }

    /// Each radio has a phone of its own.
    fn has_app(&mut self, radio: u8, app: bool, disk: &mut impl Disk) {
        if let Some(x) = self.users.get(radio as usize).copied().filter(|x| crate::LINKS && x.is(crate::APP) != app) {
            self.save(disk, b'F', &[&[radio, x.flags ^ crate::APP]]);
        }
    }

    /// What is waiting for me or from me, the newest first. Or with a list of numbers: send
    /// me those again.
    fn waiting_for(&mut self, u: u8, mut q: Reader, most: usize, disk: &mut impl Disk, out: &mut Buf<ANSWER>) -> Option<()> {
        let (_, how, to) = (q.u8()?, q.u8()?, q.var()?);
        let me = self.main(u);
        out.put(&[MISSING, 0]);
        if how & PICK != 0 {
            let count = q.u8()? as usize;
            let ids = q.0.get(..count * 4)?.as_chunks::<4>().0;
            self.arrive(u, disk);
            let mut radios = [crate::NOBODY; crate::RADIOS];
            for id in ids {
                let id = u32::from_le_bytes(*id);
                let mine = self.numbered(id).copied().filter(|m| self.is_waiting(m, me) && m.to == me);
                let Some(m) = mine else { continue };
                let wanted = crate::on_chip(m.room & !crate::ON_RADIO) | crate::WANTED;
                // What is only in memory is no reason to write to the chip. And if it still has to go out,
                // it does that also if the chip can't be written
                let known = crate::on_chip(m.room) == wanted || self.save(disk, b'H', &[&id.to_le_bytes(), &[wanted]]);
                self.mark(id, crate::WANTED, true);
                if known || m.room & crate::ON_RADIO == 0 {
                    let radio = self.wants(u, &m, disk).filter(|r| !radios.contains(r));
                    if let (Some(r), Some(free)) = (radio, radios.iter_mut().find(|r| **r == crate::NOBODY)) {
                        *free = r;
                    }
                }
            }
            // What else was in vain gets a chance now and then, or it would always be only these
            if self.one_in_eight(u as u32) {
                self.new_chance(&radios, disk);
            }
            return Some(());
        }
        let to = if to == 0 { u32::MAX } else { to };
        let (mut id_before, mut date_before) = (0u32, 0u32);
        for m in self.all().rev().filter(|m| m.id <= to && self.is_waiting(m, me)) {
            let mut raw = Buf::new();
            let Some(date) = self.unlocked_record(m, disk, &mut raw) else { continue };
            let mut one = Buf::<32>::new();
            one.var(m.id.abs_diff(id_before));
            let packet = crate::parts(raw.get()).2;
            let (state, len) = if m.room & crate::DONE > 0 { (GOT_IT, byte(packet, 0)) } else { (m.room & (crate::ON_RADIO | crate::ASKED_FOR) | if m.room & crate::WANTED > 0 { WANTS_IT } else { 0 }, packet.len() as u8) };
            one.put(&[m.from, m.to, state]);
            one.signed(date.wrapping_sub(date_before) as i32);
            one.put(&[len]);
            one.put(raw.get().get(..4)?);
            if out.n + one.n > most {
                *out.b.get_mut(1)? = 1;
                break;
            }
            out.put(one.get());
            (id_before, date_before) = (m.id, date);
        }
        Some(())
    }

    /// The app of the sender had no receipt from the other radio, and asks if the board heard
    /// the message at least: to whom, how many seconds ago the first and the last try were, how
    /// many tries, the length of the packet, and the numbers of all receipts that would do. The
    /// board can't know which packet it is, so it takes all of that length from that time, the
    /// first ones first. Tries from another time stay too, and once one is confirmed, all others
    /// go.
    fn was_heard(&mut self, u: u8, mut q: Reader, now: Now, disk: &mut impl Disk, out: &mut Buf<ANSWER>) -> Option<()> {
        let (_, to) = (q.u8()?, q.u8()?);
        let (first, last) = (u16::from_le_bytes([q.u8()?, q.u8()?]) as u32, u16::from_le_bytes([q.u8()?, q.u8()?]) as u32);
        let tries = q.u8()? as usize;
        let (packet, count) = (q.u8()? as usize, q.u8()? as usize);
        let mut receipts = [0u8; crate::RECEIPTS];
        copy(&mut receipts, q.0.get(..count * 4).filter(|r| (4..=crate::RECEIPTS).contains(&r.len()))?);
        let me = self.main(u);
        // The board may have heard it a bit later, and this question took a moment too
        let time = now.unix.saturating_sub(first.min(3600) + 5)..=now.unix.saturating_sub(last.min(first)).saturating_add(5);
        let mut raw = Buf::new();
        // Those that could be it, those that are known to be, and whether one is from this time
        let (mut found, mut known, mut there, mut done) = ([0u32; crate::TRIES], [0u32; crate::TRIES], false, false);
        // The latest one from this time that an earlier question was about, and what came since.
        // How many that is counts too if there is no room here
        let (mut before, mut fresh, mut since) = (0, [0u32; crate::TRIES], 0);
        for m in self.all().filter(|m| crate::is_locked(m.room) && (m.from, m.to) == (me, to)) {
            let Some(date) = self.read_record(m, disk, &mut raw) else {
                // That could be the one, so nobody can say it's one of the others
                out.put(&[HAND_IN, BROKEN]);
                return Some(());
            };
            let Some(date) = date else { continue };
            let now = time.contains(&date) && crate::parts(raw.get()).2.len() == packet;
            let number = raw.get().get(..4).unwrap_or(&[]);
            if m.room & crate::DONE > 0 {
                // Before anybody asked, the board only knew the number of one try
                done |= crate::share(crate::parts(raw.get()).0, &receipts);
                continue;
            }
            let list = if m.room & crate::ASKED_FOR > 0 {
                if receipts.get(..4) != Some(number) {
                    continue;
                }
                // Asked already, but the answer got lost. If that was "send it again", it still is
                there |= now && m.room & crate::UNSURE == 0;
                if now {
                    (before, fresh, since) = (m.id, [0; crate::TRIES], 0);
                }
                &mut known
            } else if now && (number == [0; 4] || receipts.as_chunks::<4>().0.iter().any(|r| r == number)) {
                // If the board knows the number of a receipt, that has to be one of them
                if let Some(free) = fresh.get_mut(since) {
                    *free = m.id;
                }
                since += 1;
                &mut found
            } else {
                continue;
            };
            if let Some(free) = list.iter_mut().find(|f| **f == 0) {
                *free = m.id;
            }
        }
        let mut old = known.iter().filter(|id| **id > 0).count();
        let result = if to == me || !self.is_member(to) || self.main(to) != to {
            NOWHERE
        } else if done {
            // The other app has it, and nobody has to keep another try
            KEPT
        } else {
            // If there are more than the app has sent, some are from somebody else. Those don't
            // push out what is here, and nobody can say that the real one is there. Some can be left
            // from an earlier question, which had no place for them or was interrupted. They have
            // lower numbers than those that got a new one. Those stay uncertain, and say nothing
            // about what came since
            let few = since <= tries;
            let mut result = if there { KEPT } else { AGAIN };
            // Those that are certain come first, and then the first ones first
            let certain = if few { fresh } else { [0; crate::TRIES] };
            for id in certain.into_iter().chain(found).filter(|id| *id > 0) {
                let sure = few && id > before;
                let Some(m) = self.numbered(id).copied() else { continue };
                let Some(date) = self.read_record(&m, disk, &mut raw) else {
                    result = BROKEN;
                    break;
                };
                let Some(date) = date else { continue };
                // The power failed after the new one was there, and before this one went
                if known.iter().any(|id| *id > m.id && self.is_twin(*id, crate::parts(raw.get()).2, disk)) {
                    self.erase(&m, disk);
                    continue;
                }
                // So many for one message. Then the oldest makes room, once the new one is there.
                // Without room this goes on nevertheless, because of twins
                let full = old >= crate::TRIES;
                let oldest = known.iter_mut().find(|id| **id > 0).filter(|_| full);
                if full && (!sure || oldest.is_none()) {
                    continue;
                }
                if oldest.is_none() && self.mail_full(me, to).is_some() {
                    // If not all that are certain have a place, the real one may be without. The
                    // others don't matter
                    result = if there || (!sure && result == KEPT) { KEPT } else { FULL };
                    break;
                }
                copy(raw.b.get_mut(..crate::RECEIPTS)?, &receipts);
                // The numbers are in the middle of the record, so once more with them
                let room = m.room | crate::ASKED_FOR | if sure { 0 } else { crate::UNSURE };
                if !(self.save_locked(room, m.from, m.to, date, raw.get(), disk) && self.erase(&m, disk)) {
                    result = BROKEN;
                    break;
                }
                self.renumber(&m);
                match oldest.map(core::mem::take).and_then(|id| self.numbered(id).copied()) {
                    Some(oldest) => {
                        self.erase(&oldest, disk);
                    }
                    None => old += 1,
                }
                if sure {
                    // It's real, so it was no favour, and it doesn't wait behind others
                    self.favours = self.favours.saturating_sub(1);
                    if let Some(r) = self.radio_for(to, raw.get()).filter(|_| m.room & crate::ON_RADIO == 0) {
                        self.once_more(r);
                    }
                    result = KEPT;
                }
            }
            result
        };
        out.put(&[HAND_IN, result]);
        Some(())
    }

    /// Whether it has the same packet. By itself, because the stack is small.
    #[inline(never)]
    fn is_twin(&self, id: u32, packet: &[u8], disk: &mut impl Disk) -> bool {
        let mut other = Buf::new();
        self.numbered(id).is_some_and(|x| self.unlocked_record(x, disk, &mut other).is_some()) && crate::parts(other.get()).2 == packet
    }

    /// The app has these now, so nobody needs them here any more. If the sender's app says it,
    /// the other radio has confirmed them there, which the board can miss. That can come late, so
    /// that it knows what is on the other phone is a question of its own.
    fn have(&mut self, u: u8, mut q: Reader, what: u8, disk: &mut impl Disk, out: &mut Buf<ANSWER>) -> Option<()> {
        let (count, me) = (q.u8()?, self.main(u));
        // Nothing changes if the question is cut off
        let mut all = Reader(q.0);
        for _ in 0..count {
            all.var()?;
        }
        let (mut left, mut done) = (count as usize, 0);
        while left > 0 {
            let mut ids = [0; crate::AT_ONCE];
            for id in ids.iter_mut().take(left) {
                *id = q.var()?;
                if self.numbered(*id).is_none_or(|m| !self.is_waiting(m, me)) {
                    *id = 0;
                }
            }
            left = left.saturating_sub(crate::AT_ONCE);
            // If that doesn't work, the app says all of it again
            let fine = what == SEEN || self.erase_tries(&ids, disk);
            for id in ids.into_iter().filter(|id| fine && *id > 0) {
                let Some(m) = self.numbered(id).copied().filter(|m| self.is_waiting(m, me)) else { continue };
                done += match (what, m.room & crate::DONE > 0) {
                    (SEEN, true) => self.erase(&m, disk),
                    (HAVE, false) if m.to == me => self.on_phone(&m, disk),
                    (HAVE, false) if m.room & crate::ON_RADIO == 0 => self.only_on_radio(id, false, disk),
                    _ => false,
                } as u8;
            }
        }
        out.put(&[what, done]);
        Some(())
    }

    /// The keys of somebody's radios, the one used last first. An app needs them as contacts.
    fn radios_of(&self, mut q: Reader, most: usize, out: &mut Buf<ANSWER>) -> Option<()> {
        let account = q.u8()?;
        if !self.is_member(account) || self.main(account) != account {
            return None;
        }
        out.put(&[RADIOS, 0]);
        // The one whose app asked last comes first. Then quarters of days since it was used
        let latest = self.users.get(account as usize).map_or(0, |x| x.last);
        let ago = |r: u8| {
            let here = self.here.get(r as usize).copied().unwrap_or(0);
            (r + 1 != latest, self.users.get(r as usize).map_or(u16::MAX, |x| self.quarter.wrapping_sub(x.used)), u32::MAX - here, r)
        };
        let mut last = None;
        while let Some(next) = self.radios(account).map(ago).filter(|a| last.is_none_or(|l| *a > l)).min() {
            if out.n + 32 > most {
                break;
            }
            out.put(&self.users.get(next.3 as usize)?.key);
            *out.b.get_mut(1)? += 1;
            last = Some(next);
        }
        Some(())
    }
}

/// Multiplication in the field with 2^32 elements, modulo x^32 + x^7 + x^3 + x^2 + 1.
pub fn times(a: u32, b: u32) -> u32 {
    Times::new(a).by(b)
}

/// The same for many numbers in a row: a number times everything that four bits can be.
struct Times([u32; 16]);

impl Times {
    fn new(a: u32) -> Times {
        let mut all = [0u32; 16];
        for i in 1..16usize {
            let half = all.get(i / 2).copied().unwrap_or(0);
            let twice = (half << 1) ^ if half >> 31 == 1 { 0x8D } else { 0 };
            if let Some(x) = all.get_mut(i) {
                *x = twice ^ if i % 2 == 1 { a } else { 0 };
            }
        }
        Times(all)
    }
    fn by(&self, b: u32) -> u32 {
        (0..8).rev().fold(0, |all: u32, i| {
            // The four bits that fall out at the top come back in, times 0x8D
            let out = all >> 28;
            (all << 4) ^ out ^ (out << 2) ^ (out << 3) ^ (out << 7) ^ self.0.get((b >> (4 * i) & 15) as usize).copied().unwrap_or(0)
        })
    }
}

const _: () = assert!(USERS <= 250 && ADMIN < 16);

/// Tells one message from another in four bytes. Never 0.
pub fn fingerprint(date: u32, text: &[u8]) -> [u8; 4] {
    let hash = sha256(&[&date.to_le_bytes(), text]);
    let mut four = [0; 4];
    copy(&mut four, &hash);
    if four == [0; 4] { [1, 0, 0, 0] } else { four }
}

/// Of all parts together. Without a copy of them, because this runs deep down on a small stack.
pub fn sha256(parts: &[&[u8]]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74,
        0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d,
        0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e,
        0x92722c85, 0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5,
        0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut h = [0x6a09e667u32, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19];
    // A one after the data, zeros, and its length in bits at the end of a block
    let len = parts.iter().fold(0u32, |n, p| n.wrapping_add(p.len() as u32));
    let mut bytes = parts.iter().copied().flatten().copied().chain([0x80]);
    let blocks = len.wrapping_add(8) / 64 + 1;
    for block in 1..=blocks {
        let mut w = [0u32; 16];
        for x in &mut w {
            for _ in 0..4 {
                *x = *x << 8 | bytes.next().unwrap_or(0) as u32;
            }
        }
        if block == blocks {
            let [.., last] = &mut w;
            *last = len.wrapping_mul(8);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut i] = h;
        for (n, k) in K.iter().enumerate() {
            // The oldest of the last 16 goes, and a new one comes in its place
            let at = |i: usize| w.get((n + i) % 16).copied().unwrap_or(0);
            let (w0, w1, w9, w14) = (at(0), at(1), at(9), at(14));
            let s0 = w1.rotate_right(7) ^ w1.rotate_right(18) ^ (w1 >> 3);
            let s1 = w14.rotate_right(17) ^ w14.rotate_right(19) ^ (w14 >> 10);
            if let Some(x) = w.get_mut(n % 16) {
                *x = w0.wrapping_add(s0).wrapping_add(w9).wrapping_add(s1);
            }

            let t1 = i.wrapping_add(e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25)).wrapping_add((e & f) ^ (!e & g)).wrapping_add(*k).wrapping_add(w0);
            let t2 = (a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22)).wrapping_add((a & b) ^ (a & c) ^ (b & c));
            (i, g, f, e, d, c, b, a) = (g, f, e, d.wrapping_add(t1), c, b, a, t1.wrapping_add(t2));
        }
        for (x, y) in h.iter_mut().zip([a, b, c, d, e, f, g, i]) {
            *x = x.wrapping_add(y);
        }
    }
    let mut out = [0; 32];
    for (o, x) in out.as_chunks_mut::<4>().0.iter_mut().zip(h) {
        *o = x.to_be_bytes();
    }
    out
}
