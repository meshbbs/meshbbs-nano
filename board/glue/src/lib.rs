//! The board behind a few C functions, for the browser and radio firmware.
//!
//! Everything runs on one thread. Put bytes from the radio in `bbs_input`,
//! call `bbs_receive`, then send what is in `bbs_output` to the radio.
#![no_std]

use core::ptr::addr_of_mut;
use board::{Buf, Disk, Node, Now};

#[cfg_attr(target_arch = "wasm32", link(wasm_import_module = "env"))]
extern "C" {
    /// Disk 0 is the log. Disk 1 is the new, empty one while tidying up.
    fn bbs_disk_read(disk: u32, at: u32, to: *mut u8, len: u32) -> u32;
    fn bbs_disk_write(disk: u32, at: u32, from: *const u8, len: u32) -> u32;
}

/// If any code path could panic, linking fails on this name.
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    #[cfg_attr(target_arch = "wasm32", link(wasm_import_module = "env"))]
    extern "C" {
        fn this_program_could_panic() -> !;
    }
    unsafe { this_program_could_panic() }
}

struct Host(u32);

impl Disk for Host {
    fn read(&mut self, at: u32, buf: &mut [u8]) -> usize {
        // SAFETY: the host fills at most `len` bytes. Clamped in case it lies.
        unsafe { (bbs_disk_read(self.0, at, buf.as_mut_ptr(), buf.len() as u32) as usize).min(buf.len()) }
    }
    fn write(&mut self, at: u32, data: &[u8]) -> bool {
        unsafe { bbs_disk_write(self.0, at, data.as_ptr(), data.len() as u32) == data.len() as u32 }
    }
}

const INPUT: usize = 512;
#[cfg(not(feature = "large"))]
static mut NODE: Node = Node::new();
/// The large board lives in memory the host provides through `bbs_place`.
#[cfg(feature = "large")]
static mut PLACE: *mut Node = core::ptr::null_mut();
static mut IN: [u8; INPUT] = [0; INPUT];
static mut OUT: Buf<512> = Buf::new();

/// SAFETY: single-threaded, and no function here calls another.
macro_rules! the {
    ($x:ident) => {
        unsafe { &mut *addr_of_mut!($x) }
    };
}

#[cfg(not(feature = "large"))]
fn node() -> &'static mut Node {
    the!(NODE)
}

/// SAFETY: `bbs_place` comes first, or this stops with a clear cause.
#[cfg(feature = "large")]
fn node() -> &'static mut Node {
    unsafe { &mut *PLACE }
}

/// Zeroed memory of `bbs_memory` bytes, aligned to 8, that is never freed.
/// A new board is all zeros, so nothing has to be written there.
#[cfg(feature = "large")]
#[no_mangle]
pub extern "C" fn bbs_place(at: *mut u8) {
    unsafe { PLACE = at as *mut Node }
}

#[no_mangle]
pub extern "C" fn bbs_start(seed: u32) {
    node().boot(&mut Host(0), seed);
}

/// Where to put received bytes: 512 at most.
#[no_mangle]
pub extern "C" fn bbs_input() -> *mut u8 {
    addr_of_mut!(IN) as *mut u8
}

/// Returns how many bytes to send to the radio.
#[no_mangle]
pub extern "C" fn bbs_receive(len: u32, ms: u64, unix: u32) -> u32 {
    let out = the!(OUT);
    out.clear();
    let data = the!(IN).get(..len as usize).unwrap_or(&[]);
    node().receive(data, Now { ms, unix }, &mut Host(0), out);
    out.get().len() as u32
}

/// Returns how many bytes to send to the radio.
#[no_mangle]
pub extern "C" fn bbs_tick(ms: u64, unix: u32, quiet: u32) -> u32 {
    let out = the!(OUT);
    out.clear();
    node().tick(Now { ms, unix }, quiet != 0, out);
    out.get().len() as u32
}

#[no_mangle]
pub extern "C" fn bbs_output() -> *const u8 {
    the!(OUT).get().as_ptr()
}

#[no_mangle]
pub extern "C" fn bbs_alive() -> u32 {
    node().alive as u32
}

#[no_mangle]
pub extern "C" fn bbs_log_size() -> u32 {
    node().log_size()
}

/// Bytes of memory the whole board uses.
#[no_mangle]
pub extern "C" fn bbs_memory() -> u32 {
    core::mem::size_of::<Node>() as u32
}

/// Copy what is still needed from disk 0 to disk 1, `most` bytes of it. The
/// host then swaps them.
#[no_mangle]
pub extern "C" fn bbs_compact(most: u32) -> u32 {
    node().compact(&mut Host(0), &mut Host(1), most) as u32
}

// For hosts that can receive an update

#[cfg(feature = "updates")]
pub use updates::*;

#[cfg(feature = "updates")]
mod updates {
    use super::*;

    #[no_mangle]
    pub extern "C" fn bbs_can_update() {
        node().can_update();
    }

    /// 1 once each time the sysop asks for an update.
    #[no_mangle]
    pub extern "C" fn bbs_wants_update() -> u32 {
        node().wants_update() as u32
    }

    /// Send the text in `bbs_input` to whoever asked for the update.
    #[no_mangle]
    pub extern "C" fn bbs_tell_updater(len: u32) {
        node().tell_updater(the!(IN).get(..len as usize).unwrap_or(&[]));
    }
}
