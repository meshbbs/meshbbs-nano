//! The board behind a few C functions, for the browser and radio firmware.
//!
//! Everything runs on one thread. Put bytes from the radio in `bbs_input`,
//! call `bbs_receive`, then send what is in `bbs_output` to the radio.
#![no_std]

use core::ptr::addr_of_mut;
use board::{sync::Question, Answer, Buf, Node, Now, Overheard, Role};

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
static mut ANSWER: Answer = Buf::new();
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
    node().receive(data, Now { ms, unix }, disk(), out, the!(ANSWER));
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
/// `key` has 32 bytes. `role` is 1 if they proved to be the owner, 2 if they know
/// the password for users, and otherwise 0. The same goes for bits 0 and 1 of the
/// flags in the list of contacts.
#[no_mangle]
pub extern "C" fn bbs_login(key: *const u8, role: u32) {
    // SAFETY: the host passes a whole key.
    let key = unsafe { &*(key as *const [u8; 32]) };
    let role = match role {
        1 => Role::Owner,
        2 => Role::User,
        _ => Role::Guest,
    };
    node().login(key, role, disk());
}

/// Call this after `bbs_login` for somebody who got in with a password that is
/// wrong, to tell them. `late` is 1 if there were too many for it to be compared.
#[no_mangle]
pub extern "C" fn bbs_wrong(key: *const u8, late: u32) {
    // SAFETY: the host passes a whole key.
    node().wrong(unsafe { &*(key as *const [u8; 32]) }, late != 0);
}

/// Somebody's app asks for messages: a request packet whose fifth byte is 0x42, and what
/// follows that byte in `bbs_input`. Returns the length of the answer in `bbs_output`,
/// at most `most`, or 0 for none. `sent` are the first four bytes of the packet, the
/// date there. See docs/SYNC.md.
#[no_mangle]
pub extern "C" fn bbs_ask(key: *const u8, len: u32, sent: u32, most: u32, ms: u64, unix: u32) -> u32 {
    // SAFETY: the host passes a whole key.
    let key = unsafe { &*(key as *const [u8; 32]) };
    let out = the!(OUT);
    out.clear();
    let text = the!(IN).get(..len as usize).unwrap_or(&[]);
    let question = Question { text, sent, most: most as usize };
    let mut answer = Buf::new();
    if node().ask(key, &question, Now { ms, unix }, disk(), &mut answer) {
        out.put(answer.get());
    }
    out.get().len() as u32
}

/// Whether there is a log of the channel that everybody has, for `bbs_heard`.
#[no_mangle]
pub extern "C" fn bbs_logs() -> u32 {
    node().logs() as u32
}

/// Start that log with 1, or stop writing to it with 0. Returns 1 if that worked.
#[no_mangle]
pub extern "C" fn bbs_set_log(on: u32) -> u32 {
    node().set_log(on == 1, disk()) as u32
}

/// The channels to listen to, from 0 on. Puts the key of this one, 16 bytes, and then its
/// name in `bbs_output`. Returns its room, plus 256 if only users see it, plus 65536 for
/// each letter of the name, or 0 if there is none with this number. There are 5 at most,
/// and not always without a gap.
#[no_mangle]
pub extern "C" fn bbs_channel(n: u32) -> u32 {
    let Some((room, key, private)) = u8::try_from(n).ok().and_then(|n| node().channel(n)) else { return 0 };
    let out = the!(OUT);
    out.clear();
    out.put(&key);
    let name = node().channel_name(room);
    out.put(name);
    room as u32 | (private as u32) << 8 | (name.len() as u32) << 16
}

/// Listen to one more channel: its key, 16 bytes, and then the name in `bbs_input`. `what`
/// is 1 if everybody may see it, 2 if only users, and 0 to stop listening. The same name
/// again changes the key. With 16 more it only looks if that is possible. Returns 1 if
/// that worked, or 2 if it was there already.
#[no_mangle]
pub extern "C" fn bbs_set_channel(len: u32, what: u32) -> u32 {
    let Some((key, name)) = the!(IN).get(..len as usize).and_then(|b| b.split_first_chunk::<16>()) else { return 0 };
    let there = node().place_for_channel(name, what & 15 > 0).map_or(0, |(_, there)| 1 + there as u32);
    if what < 16 && there > 0 && !node().set_channel(name, (what > 0).then_some(key), what == 2, disk()) {
        return 0;
    }
    there
}

/// The radio heard a message on the channel of that room: its date and the text, as they
/// were sent, in `bbs_input`. Returns 1 if it was written down.
#[no_mangle]
pub extern "C" fn bbs_heard(room: u32, len: u32, ms: u64, unix: u32) -> u32 {
    let Some((date, text)) = the!(IN).get(..len as usize).and_then(|b| b.split_first_chunk::<4>()) else { return 0 };
    node().heard(room as u8, u32::from_le_bytes(*date), text, Now { ms, unix }, disk()) as u32
}

/// Whether a private message to somebody whose key begins with `to`, from somebody whose key
/// begins with `from`, could be between two people here. Then the board wants it.
#[no_mangle]
pub extern "C" fn bbs_between(to: u32, from: u32) -> u32 {
    node().between(to as u8, from as u8) as u32
}

/// The radio overheard such a message: in `bbs_input` the number of its receipt, 4 bytes, or
/// 0 if nobody knows it, how many bytes say which way it came, 1 byte, and those, as the radio
/// likes. Then the packet without its header and path. `what` is 1 if the other radio
/// confirmed it, plus 256 for each second since then. The board can't open it, but sends it
/// again. Returns 1 if that is taken care of.
#[no_mangle]
pub extern "C" fn bbs_overheard(len: u32, what: u32, ms: u64, unix: u32) -> u32 {
    let Some((receipt, rest)) = the!(IN).get(..len as usize).and_then(|b| b.split_first_chunk::<4>()) else { return 0 };
    let Some((way, packet)) = rest.split_first().and_then(|(n, rest)| rest.split_at_checked(*n as usize)) else { return 0 };
    let heard = Overheard { packet, way, receipt: u32::from_le_bytes(*receipt), on_radio: what & 1 > 0, ago: what >> 8 };
    node().overheard(&heard, Now { ms, unix }, disk()) as u32
}

/// The command to send something with type 127 has only the number of a message instead of a
/// text: a packet to be sent as it is. This puts it in `bbs_output`, after four numbers of 4
/// bytes: any of these receipts will do, and zeros mean nobody knows. Between them is which way
/// it came, as `bbs_overheard` got it. For an odd attempt, send it that way, and else the way
/// that the radio knows. Returns the length of all, or 0 if it is gone.
#[no_mangle]
pub extern "C" fn bbs_locked(id: u32) -> u32 {
    let out = the!(OUT);
    if node().locked(id, disk(), out) { out.get().len() as u32 } else { 0 }
}

/// Random bytes in `bbs_input`, 64 at most, for the codes that link another radio to an
/// account. Call this after every start.
#[no_mangle]
pub extern "C" fn bbs_mix(len: u32) {
    node().mix(the!(IN).get(..len as usize).unwrap_or(&[]));
}

/// How many accounts there are, for `bbs_account`. Each further radio of somebody counts
/// as one.
#[no_mangle]
pub extern "C" fn bbs_accounts() -> u32 {
    node().accounts() as u32
}

/// So that nobody has to log in again after a restart: writes the key of this
/// account, 32 bytes, and returns 1 for a guest and 2 for a user. Or 0, and
/// nothing is written, if nobody may come in with it.
#[no_mangle]
pub extern "C" fn bbs_account(i: u32, key: *mut u8) -> u32 {
    found(u8::try_from(i).ok().and_then(|i| node().account(i)), key)
}

/// The same for a key of which the first `len` bytes are known, 6 at least.
#[no_mangle]
pub extern "C" fn bbs_account_of(key: *mut u8, len: u32) -> u32 {
    // SAFETY: the host has space for a whole key there.
    let known = unsafe { *(key as *const [u8; 32]) };
    found(known.get(..len as usize).and_then(|k| node().account_of(k)), key)
}

fn found(account: Option<(&[u8; 32], bool)>, to: *mut u8) -> u32 {
    let Some((key, user)) = account else { return 0 };
    // SAFETY: the host has space for a whole key there.
    unsafe { *(to as *mut [u8; 32]) = *key };
    1 + user as u32
}

/// The date on the last message from this key, by its sender's own clock, or 0.
/// Refuse whatever is older after a restart, or somebody could record a command and
/// use it again. `key` has 32 bytes.
#[no_mangle]
pub extern "C" fn bbs_last_sent(key: *const u8) -> u32 {
    // SAFETY: the host passes a whole key.
    node().last_sent(unsafe { &*(key as *const [u8; 32]) })
}

/// No date from `bbs_last_sent` is later than `now` after this. For when somebody's
/// clock was far ahead, and the owner knows that the radio's own one is right.
#[no_mangle]
pub extern "C" fn bbs_forgive(now: u32) {
    node().forgive(now, disk());
}

/// Call this when the app of somebody who logged in says that it is still there,
/// and `bbs_tick` soon: new posts keep coming. `key` has 32 bytes.
#[no_mangle]
pub extern "C" fn bbs_stay(key: *const u8) {
    // SAFETY: the host passes a whole key.
    let key = unsafe { &*(key as *const [u8; 32]) };
    node().stay(key, disk());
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

/// How much people here wrote since the start.
#[no_mangle]
pub extern "C" fn bbs_posted() -> u32 {
    node().posted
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
