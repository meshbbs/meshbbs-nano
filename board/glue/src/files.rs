//! The host keeps the log in a file.
use super::node;
use board::Disk;

#[cfg_attr(target_arch = "wasm32", link(wasm_import_module = "env"))]
extern "C" {
    /// Disk 0 is the log. Disk 1 is the new, empty one while tidying up.
    fn bbs_disk_read(disk: u32, at: u32, to: *mut u8, len: u32) -> u32;
    fn bbs_disk_write(disk: u32, at: u32, from: *const u8, len: u32) -> u32;
}

pub struct Host(u32);

impl Disk for Host {
    fn read(&mut self, at: u32, buf: &mut [u8]) -> usize {
        // SAFETY: the host fills at most `len` bytes. Clamped in case it lies.
        unsafe { (bbs_disk_read(self.0, at, buf.as_mut_ptr(), buf.len() as u32) as usize).min(buf.len()) }
    }
    fn write(&mut self, at: u32, data: &[u8]) -> bool {
        unsafe { bbs_disk_write(self.0, at, data.as_ptr(), data.len() as u32) == data.len() as u32 }
    }
}

static mut LOG: Host = Host(0);

pub fn disk() -> &'static mut Host {
    // SAFETY: single-threaded, and nothing keeps it.
    unsafe { &mut *core::ptr::addr_of_mut!(LOG) }
}

#[no_mangle]
pub extern "C" fn bbs_start(seed: u32) {
    // May not be the first time.
    // SAFETY: a new board is all zeros. It is too large for the stack.
    unsafe { core::ptr::write_bytes(node() as *mut board::Node, 0, 1) };
    node().boot(disk(), seed);
}

/// After every `bbs_start`: the `most` that `bbs_compact` will get.
#[no_mangle]
pub extern "C" fn bbs_space(most: u32) {
    node().set_space(most);
}

/// Copy what is still needed from disk 0 to disk 1, `most` bytes of it. The
/// host then swaps them.
#[no_mangle]
pub extern "C" fn bbs_compact(most: u32) -> u32 {
    node().compact(&mut Host(0), &mut Host(1), most) as u32
}
