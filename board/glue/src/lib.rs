//! The board behind a few C functions, for the browser and radio firmware.
//!
//! Everything runs on one thread. Put bytes from the radio in `bbs_input`,
//! call `bbs_receive`, then send what is in `bbs_output` to the radio.
#![no_std]

use core::ptr::addr_of_mut;
use board::{Buf, Node, Now};

/// If any code path could panic, linking fails on this name.
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    #[cfg_attr(target_arch = "wasm32", link(wasm_import_module = "env"))]
    extern "C" {
        fn this_program_could_panic() -> !;
    }
    unsafe { this_program_could_panic() }
}

const INPUT: usize = 512;
#[cfg(not(feature = "large"))]
static mut NODE: Node = Node::new();
/// The large board lives in memory the host provides through `bbs_place`.
#[cfg(feature = "large")]
static mut PLACE: *mut Node = core::ptr::null_mut();
static mut IN: [u8; INPUT] = [0; INPUT];
static mut OUT: Buf<512> = Buf::new();
static mut WAIT: u32 = 0;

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
    node().receive(data, Now { ms, unix }, disk(), out);
    out.get().len() as u32
}

/// Returns how many bytes to send to the radio.
#[no_mangle]
pub extern "C" fn bbs_tick(ms: u64, unix: u32, quiet: u32) -> u32 {
    let out = the!(OUT);
    out.clear();
    *the!(WAIT) = node().tick(Now { ms, unix }, quiet != 0, disk(), out);
    out.get().len() as u32
}

/// Milliseconds after the last `bbs_tick` until the next one is worth it, unless
/// something is received before.
#[no_mangle]
pub extern "C" fn bbs_wait() -> u32 {
    *the!(WAIT)
}

/// Call this for everybody who logs in, before passing on what they write, and
/// `bbs_tick` soon: members get what they missed. That takes a radio that says it
/// is a room server (3, after the 5 it answers to 1). Posts are of MeshCore's
/// signed kind (2) and start with 4 bytes of their author's key.
/// `key` has 32 bytes, `owner` is 1 if they proved to be the owner.
#[no_mangle]
pub extern "C" fn bbs_login(key: *const u8, owner: u32) {
    // SAFETY: the host passes a whole key.
    let key = unsafe { &*(key as *const [u8; 32]) };
    node().login(key, owner != 0);
}

/// The sysop's own words for newcomers, from `bbs_input`: 100 bytes at most, or
/// none for the usual ones. The board forgets them when it starts.
#[no_mangle]
pub extern "C" fn bbs_greet(len: u32) {
    node().greet(the!(IN).get(..len as usize).unwrap_or(&[]));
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

// Where the log lives

#[cfg(not(feature = "flash"))]
mod files;
#[cfg(not(feature = "flash"))]
use files::disk;
#[cfg(feature = "flash")]
mod chip;
#[cfg(feature = "flash")]
use chip::disk;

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
