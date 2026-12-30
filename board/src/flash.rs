//! The log on a bare flash chip, without a file system.
//!
//! Flash can't be written twice. To use a place again means erasing 4 KB, which
//! slowly wears it out. So the chip is split in two halves. One holds the
//! log, which only grows, and nothing is erased until it is nearly full. Then
//! what is still needed goes to the other half. Its first bytes are written
//! last, so a power failure at any moment leaves one good half. The old half is
//! erased right after that: messages that are deleted later must not live on
//! there. Erasing takes long, and the radio has other things to do, so `sweep`
//! does it in small steps. Only if somebody deletes a message before that is
//! done, the rest is erased at once.
use crate::{copy, u32at, Disk, Node};
use core::cell::RefCell;

const SECTOR: u32 = 4096;
const PAGE: usize = 256;
const CACHE: usize = 1024;
const NAME: &[u8; 8] = b"NanoBBS1";
/// A record may end in bytes that look blank, but never in this many.
const TAIL: u32 = 8;

/// A flash chip. Positions and lengths are always multiples of 4, and buffers
/// are aligned to 4 in memory. A write stays within one page of 256 bytes.
pub trait Chip {
    fn size(&self) -> u32;
    fn read(&mut self, at: u32, buf: &mut [u8]) -> bool;
    fn write(&mut self, at: u32, data: &[u8]) -> bool;
    /// Erase the 4 KB that start here.
    fn erase(&mut self, at: u32) -> bool;
}

#[derive(Clone)]
#[repr(align(4))]
struct Aligned<const N: usize>([u8; N]);

#[derive(Clone)]
pub struct Flash<C> {
    chip: C,
    /// Which half holds the log, and how often it has moved.
    half: u8,
    number: u32,
    /// For each half, where the last byte that isn't blank ends.
    end: [u32; 2],
    page: Aligned<PAGE>,
    /// What is there before and after writing, without losing what is in the cache.
    there: Aligned<PAGE>,
    /// While tidying: what will go to the other half as a whole page, and to where.
    late: [u8; PAGE],
    late_len: usize,
    late_at: u32,
    /// Many records are read in a row, and asking the chip takes long.
    cache: Aligned<CACHE>,
    /// The position after the start of what is in the cache, or 0.
    cached: u32,
    failed: bool,
    /// Something could not be read, so whatever was found may not be everything.
    unread: bool,
    /// How many sectors of the other half may not be blank yet, from its start.
    dirty: u32,
    /// All of them were looked at, and nothing was written there since.
    swept: bool,
}

/// One half as a disk.
struct Half<'a, 'b, C>(&'a RefCell<&'b mut Flash<C>>, u8);

impl<C: Chip> Disk for Half<'_, '_, C> {
    fn read(&mut self, at: u32, buf: &mut [u8]) -> usize {
        self.0.try_borrow_mut().map_or(0, |mut f| f.read_half(self.1, at, buf))
    }
    fn write(&mut self, at: u32, data: &[u8]) -> bool {
        self.0.try_borrow_mut().is_ok_and(|mut f| f.write_late(self.1, at, data))
    }
}

/// The current log.
impl<C: Chip> Disk for Flash<C> {
    fn read(&mut self, at: u32, buf: &mut [u8]) -> usize {
        self.read_half(self.half, at, buf)
    }
    fn write(&mut self, at: u32, data: &[u8]) -> bool {
        self.write_half(self.half, at, data)
    }
    fn forget(&mut self) -> bool {
        while self.dirty > 0 {
            if !self.sweep() && self.dirty > 0 {
                return false;
            }
        }
        true
    }
}

impl<C: Chip> Flash<C> {
    /// All zeros, if the chip is.
    pub const fn new(chip: C) -> Self {
        Flash {
            chip,
            half: 0,
            number: 0,
            end: [0; 2],
            page: Aligned([0; PAGE]),
            there: Aligned([0; PAGE]),
            late: [0; PAGE],
            late_len: 0,
            late_at: 0,
            cache: Aligned([0; CACHE]),
            cached: 0,
            failed: false,
            unread: false,
            dirty: 0,
            swept: false,
        }
    }

    /// Find the log, or start one. Whatever else was on the chip is lost, so that
    /// takes a chip which clearly has no log: one that can't be read may still have it.
    pub fn open(&mut self) -> bool {
        self.cached = 0;
        self.failed = false;
        self.unread = false;
        if self.room() < 4 * SECTOR {
            return false;
        }
        let (Some(a), Some(b)) = (self.number_of(0), self.number_of(1)) else { return false };
        // Once they agree, an earlier attempt doesn't matter
        self.unread = false;
        self.half = (b > a) as u8;
        self.number = a.max(b);
        if self.number == 0 {
            self.number = 1;
            if !self.clear(0) || !self.sign(0, 1) {
                return false;
            }
        }
        // The log may have left the other half just now, or the power failed
        // while it was moving there
        if !self.swept {
            self.dirty = self.room() / SECTOR + 1;
        }
        self.set_end(1 - self.half.min(1), 0);
        // The log has no gaps, so its end can be found by halving
        let (mut low, mut high) = (0, self.room() / CACHE as u32);
        while low < high {
            let middle = (low + high) / 2;
            let Some(blank) = self.blank_from(self.start(self.half) + middle * CACHE as u32) else { return false };
            (low, high) = if blank == 0 { (low, middle) } else { (middle + 1, high) };
        }
        let mut end = 0;
        if low > 0 {
            let last = (low - 1) * CACHE as u32;
            let Some(n) = self.blank_from(self.start(self.half) + last) else { return false };
            end = last + n;
        }
        self.set_end(self.half, end);
        true
    }

    /// How often the log has moved, plus one. Odd numbers are in the first half.
    pub fn number(&self) -> u32 {
        self.number
    }

    /// Everything that was asked for since `open` could be read.
    pub fn is_whole(&self) -> bool {
        !self.unread
    }

    /// Time to `tidy`: nearly full, or something at the end is damaged.
    pub fn untidy(&self, node: &Node) -> bool {
        self.failed || node.log_size() > self.room() / 4 * 3 || self.end_of(self.half) > node.log_size()
    }

    /// Look at one more sector of the other half, and erase it if it isn't blank.
    /// False once there is nothing left to do, or if the chip is broken: then
    /// `tidy` will notice.
    pub fn sweep(&mut self) -> bool {
        let Some(i) = self.dirty.checked_sub(1) else { return false };
        // The start goes last. Until then it shows which half is the older one
        let ok = self.clean(self.start(1 - self.half.min(1)) - SECTOR + i * SECTOR);
        if ok {
            self.dirty = i;
            self.swept = i == 0;
        }
        ok && i > 0
    }

    /// Move what is still needed to the other half. Afterwards the board has to
    /// `open` this and `boot` again, also if it fails: then the old half still
    /// counts. Takes much longer if `sweep` hasn't finished.
    pub fn tidy(&mut self, node: &mut Node) -> bool {
        let (old, new) = (self.half, 1 - self.half.min(1));
        if !self.forget() {
            return false;
        }
        // Whatever happens next, `open` has to start over
        self.swept = false;
        self.failed = false;
        let (most, number) = (self.most(), self.number + 1);
        self.late_len = 0;
        let this = RefCell::new(&mut *self);
        let moved = node.compact(&mut Half(&this, old), &mut Half(&this, new), most) && self.write_rest(new);
        // What could not be read is missing there, also if that was before
        if !moved || self.failed || self.unread || !self.sign(new, number) {
            return false;
        }
        (self.half, self.number) = (new, number);
        true
    }

    /// How large the log may be after tidying up, so that this isn't needed again soon.
    pub fn most(&self) -> u32 {
        self.room() / 2
    }

    /// Bytes for the log in each half.
    fn room(&self) -> u32 {
        (self.chip.size() / 2 / SECTOR).saturating_sub(1) * SECTOR
    }

    fn start(&self, half: u8) -> u32 {
        half as u32 * (self.room() + SECTOR) + SECTOR
    }

    fn end_of(&self, half: u8) -> u32 {
        self.end.get(half as usize).copied().unwrap_or(0)
    }

    fn set_end(&mut self, half: u8, to: u32) {
        if let Some(e) = self.end.get_mut(half as usize) {
            *e = to;
        }
    }

    /// Bring the part with this position into the cache.
    fn load(&mut self, at: u32) -> bool {
        let from = at / CACHE as u32 * CACHE as u32;
        if self.cached != from + 1 {
            self.cached = if self.chip.read(from, &mut self.cache.0) { from + 1 } else { 0 };
            self.unread |= self.cached == 0;
        }
        self.cached != 0
    }

    /// Where the blank rest of this part of the chip begins.
    fn blank_from(&mut self, at: u32) -> Option<u32> {
        self.load(at).then(|| self.cache.0.iter().rposition(|b| *b != 0xFF).map_or(0, |p| p as u32 + 1))
    }

    fn read_half(&mut self, half: u8, at: u32, buf: &mut [u8]) -> usize {
        let start = self.start(half);
        let most = (self.end_of(half) + TAIL).min(self.room()).saturating_sub(at) as usize;
        let want = buf.len().min(most);
        let mut done = 0;
        while done < want {
            let here = start + at + done as u32;
            if !self.load(here) {
                break;
            }
            let from = self.cache.0.get(here as usize % CACHE..).unwrap_or(&[]);
            let n = from.len().min(want - done);
            copy(buf.get_mut(done..want).unwrap_or(&mut []), from);
            done += n;
        }
        done
    }

    /// For many records in a row, each one after the last. A page takes as long to write
    /// as a word. Before anything counts, `write_rest` has to say that it all worked.
    fn write_late(&mut self, half: u8, at: u32, data: &[u8]) -> bool {
        for (b, at) in data.iter().zip(at..) {
            if self.late_len == 0 {
                self.late_at = at;
            }
            if let Some(x) = self.late.get_mut(self.late_len) {
                *x = *b;
            }
            self.late_len += 1;
            // At the end of a page of the chip
            if (self.start(half) + self.late_at + self.late_len as u32).is_multiple_of(PAGE as u32) && !self.write_rest(half) {
                return false;
            }
        }
        true
    }

    fn write_rest(&mut self, half: u8) -> bool {
        let (late, n) = (self.late, core::mem::take(&mut self.late_len));
        self.write_half(half, self.late_at, late.get(..n).unwrap_or(&[]))
    }

    /// The chip must be blank there, or the data all zeros.
    fn write_half(&mut self, half: u8, at: u32, data: &[u8]) -> bool {
        if at.saturating_add(data.len() as u32) > self.room() {
            return false;
        }
        let start = self.start(half) + at;
        let ok = self.put(start, data);
        // Also after a failure: something may have been written
        self.set_end(half, self.end_of(half).max(at + data.len() as u32));
        self.failed |= !ok;
        ok
    }

    fn put(&mut self, start: u32, data: &[u8]) -> bool {
        let mut rest = data;
        let mut at = start;
        while !rest.is_empty() {
            // Whole words within one page
            let lead = at as usize % 4;
            let first = at - lead as u32;
            let space = PAGE - first as usize % PAGE;
            let (now, later) = rest.split_at_checked(space - lead).unwrap_or((rest, &[]));
            let whole = (lead + now.len()).next_multiple_of(4);
            let Some(there) = self.there.0.get_mut(..whole).filter(|t| t.len() == whole) else { return false };
            if !self.chip.read(first, there) {
                return false;
            }
            // The words at both ends may hold parts of other records. On most chips
            // writing ones there changes nothing, but those by Puya, as in the XIAO
            // and the SenseCAP P1 Pro, store them. So write again what is there
            copy(&mut self.page.0, there);
            for (p, b) in self.page.0.iter_mut().skip(lead).zip(now) {
                *p &= b;
            }
            // If something else is there already, leave it alone
            let fits = self.page.0.iter().skip(lead).zip(now).all(|(p, b)| p == b);
            let Some(page) = self.page.0.get(..whole).filter(|_| fits) else { return false };
            if self.cached == first / CACHE as u32 * CACHE as u32 + 1 {
                self.cached = 0;
            }
            if !self.chip.write(first, page) || !self.chip.read(first, there) {
                return false;
            }
            // Did it really happen, and is the rest as it was?
            if there != page {
                return false;
            }
            at += now.len() as u32;
            rest = later;
        }
        true
    }

    /// Erase what isn't blank. The start goes last, to show if it was finished.
    fn clear(&mut self, half: u8) -> bool {
        let first = self.start(half) - SECTOR;
        self.set_end(half, 0);
        for i in (0..self.room() / SECTOR + 1).rev() {
            if !self.clean(first + i * SECTOR) {
                return false;
            }
        }
        true
    }

    fn clean(&mut self, sector: u32) -> bool {
        if self.blank(sector) {
            return true;
        }
        self.cached = 0;
        self.chip.erase(sector) && self.blank(sector)
    }

    fn blank(&mut self, sector: u32) -> bool {
        (0..SECTOR / CACHE as u32).all(|i| self.blank_from(sector + i * CACHE as u32) == Some(0))
    }

    fn sign(&mut self, half: u8, number: u32) -> bool {
        let at = self.start(half) - SECTOR;
        let mut name = [0; 16];
        copy(&mut name, NAME);
        copy(name.get_mut(8..).unwrap_or(&mut []), &number.to_le_bytes());
        copy(name.get_mut(12..).unwrap_or(&mut []), &(!number).to_le_bytes());
        self.put(at, &name)
    }

    /// The number of the log in this half, or 0 if there is none. Everything depends
    /// on it, so the chip has to say the same twice in a row.
    fn number_of(&mut self, half: u8) -> Option<u32> {
        let mut before = None;
        for _ in 0..4 {
            let now = self.read_number(half);
            if now.is_some() && now == before {
                return now;
            }
            before = now;
        }
        None
    }

    fn read_number(&mut self, half: u8) -> Option<u32> {
        let at = self.start(half) - SECTOR;
        self.cached = 0;
        if !self.load(at) {
            return None;
        }
        let name = self.cache.0.get(at as usize % CACHE..).unwrap_or(&[]);
        let number = u32at(name, 8);
        Some(if name.starts_with(NAME) && u32at(name, 12) == !number { number } else { 0 })
    }
}

#[cfg(test)]
impl<C> Flash<C> {
    pub fn chip(&mut self) -> &mut C {
        &mut self.chip
    }
}
