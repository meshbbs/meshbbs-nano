//! The log goes straight onto a flash chip, which the host reads and writes.
use super::node;
use board::flash::{Chip, Flash};
use board::Node;

extern "C" {
    fn bbs_chip_size() -> u32;
    /// These return 1 if it worked. See `board::flash::Chip`.
    fn bbs_chip_read(at: u32, to: *mut u8, len: u32) -> u32;
    fn bbs_chip_write(at: u32, from: *const u8, len: u32) -> u32;
    fn bbs_chip_erase(at: u32) -> u32;
}

pub struct Host;

// SAFETY: the host stays within `len`.
impl Chip for Host {
    fn size(&self) -> u32 {
        unsafe { bbs_chip_size() }
    }
    fn read(&mut self, at: u32, buf: &mut [u8]) -> bool {
        unsafe { bbs_chip_read(at, buf.as_mut_ptr(), buf.len() as u32) == 1 }
    }
    fn write(&mut self, at: u32, data: &[u8]) -> bool {
        unsafe { bbs_chip_write(at, data.as_ptr(), data.len() as u32) == 1 }
    }
    fn erase(&mut self, at: u32) -> bool {
        unsafe { bbs_chip_erase(at) == 1 }
    }
}

static mut FLASH: Flash<Host> = Flash::new(Host);
/// Tidying failed. Rather run with a long log than try again forever.
static mut GAVE_UP: bool = false;
/// The owner wants it now.
static mut ASKED: bool = false;

pub fn disk() -> &'static mut Flash<Host> {
    // SAFETY: single-threaded, and nothing keeps it.
    unsafe { &mut *core::ptr::addr_of_mut!(FLASH) }
}

/// Start the board, tidying up first if it is time. 0 if the chip doesn't work.
#[no_mangle]
pub extern "C" fn bbs_open(seed: u32) -> u32 {
    if !disk().open() {
        return 0;
    }
    // May not be the first time.
    // SAFETY: a new board is all zeros. It is too large for the stack.
    unsafe { core::ptr::write_bytes(node() as *mut Node, 0, 1) };
    node().boot(disk(), seed);
    if disk().untidy(node()) || unsafe { core::mem::take(&mut *core::ptr::addr_of_mut!(ASKED)) } {
        unsafe { GAVE_UP = !disk().tidy(node()) };
        // SAFETY: a new board is all zeros. It is too large for the stack.
        unsafe { core::ptr::write_bytes(node() as *mut Node, 0, 1) };
        if !disk().open() {
            return 0;
        }
        node().boot(disk(), seed);
    }
    node().set_space(disk().most());
    // With a part missing, the board would forget people and let others take their names
    disk().is_whole() as u32
}

/// How often the log has moved, plus one. Odd numbers are in the first half.
#[no_mangle]
pub extern "C" fn bbs_log_number() -> u32 {
    disk().number()
}

/// Clean a little more of the half that the log has left: 4 KB, which takes 50 ms
/// or so. 1 if there is more to do. Call it often after `bbs_open`, until it is 0.
#[no_mangle]
pub extern "C" fn bbs_sweep() -> u32 {
    disk().sweep() as u32
}

/// Tidy up at the next `bbs_open`, also if it isn't time yet.
#[no_mangle]
pub extern "C" fn bbs_tidy() {
    unsafe { ASKED = true }
}

/// 1 if it is time to restart, so that `bbs_open` can tidy up.
#[no_mangle]
pub extern "C" fn bbs_untidy() -> u32 {
    (unsafe { !GAVE_UP } && disk().untidy(node())) as u32
}
