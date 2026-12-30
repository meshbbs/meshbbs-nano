//! The only `unsafe` code: starting up, and a few Linux system calls.

use core::arch::{asm, global_asm};
use core::ptr::{addr_of, addr_of_mut};
use board::{Buf, Disk, Node, Now};

#[cfg(target_arch = "aarch64")]
mod call {
    pub const ARCH: u32 = 0xC000_00B7;
    pub const IOCTL: usize = 29;
    pub const RENAMEAT: usize = 38;
    pub const OPENAT: usize = 56;
    pub const READ: usize = 63;
    pub const WRITE: usize = 64;
    pub const PREAD: usize = 67;
    pub const PWRITE: usize = 68;
    pub const PPOLL: usize = 73;
    pub const FDATASYNC: usize = 83;
    pub const EXIT: usize = 94;
    pub const CLOCK: usize = 113;
    pub const PRCTL: usize = 167;
    pub const SOCKET: usize = 198;
    pub const CONNECT: usize = 203;
    pub const GETRANDOM: usize = 278;
}

/// The first Raspberry Pi Zero, and any 32-bit system. Uses the calls with
/// 64-bit time, so 2038 is not a problem.
#[cfg(target_arch = "arm")]
mod call {
    pub const ARCH: u32 = 0x4000_0028;
    pub const IOCTL: usize = 54;
    pub const RENAMEAT: usize = 329;
    pub const OPENAT: usize = 322;
    pub const READ: usize = 3;
    pub const WRITE: usize = 4;
    pub const PREAD: usize = 180;
    pub const PWRITE: usize = 181;
    pub const PPOLL: usize = 414;
    pub const FDATASYNC: usize = 148;
    pub const EXIT: usize = 248;
    pub const CLOCK: usize = 403;
    pub const PRCTL: usize = 172;
    pub const SOCKET: usize = 281;
    pub const CONNECT: usize = 283;
    pub const GETRANDOM: usize = 384;
}
use call::*;

/// Paths are relative to the current directory.
const HERE: usize = -100isize as usize;
/// Tidy the log at startup once it is bigger than this.
const COMPACT_OVER: u32 = 4 << 20;

/// If any code path could panic, this symbol is needed and linking fails.
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    extern "C" {
        fn this_program_could_panic() -> !;
    }
    unsafe { this_program_could_panic() }
}

#[cfg(target_arch = "aarch64")]
global_asm!(".globl _start", "_start:", "mov x29, xzr", "mov x30, xzr", "mov x0, sp", "b {}", sym start);
#[cfg(target_arch = "arm")]
global_asm!(".globl _start", "_start:", "mov r11, #0", "mov lr, #0", "mov r0, sp", "bic r1, sp, #7", "mov sp, r1",
    "b {}", sym start);

fn sys(n: usize, a: usize, b: usize, c: usize, d: usize, e: usize) -> isize {
    let r: isize;
    // SAFETY: callers pass pointers to live values with their true lengths
    #[cfg(target_arch = "aarch64")]
    unsafe {
        asm!("svc 0", in("x8") n, inlateout("x0") a as isize => r, in("x1") b, in("x2") c, in("x3") d, in("x4") e,
             options(nostack));
    }
    #[cfg(target_arch = "arm")]
    unsafe {
        asm!("svc 0", in("r7") n, inlateout("r0") a as isize => r, in("r1") b, in("r2") c, in("r3") d, in("r4") e,
             in("r5") 0, options(nostack));
    }
    r
}

/// Read or write at a position. 32-bit systems skip a register before it.
fn sys_at(n: usize, file: usize, data: usize, len: usize, at: u32) -> isize {
    #[cfg(target_arch = "aarch64")]
    return sys(n, file, data, len, at as usize, 0);
    #[cfg(target_arch = "arm")]
    return sys(n, file, data, len, 0, at as usize);
}

fn exit(message: &[u8], code: usize) -> ! {
    sys(WRITE, 2, message.as_ptr() as usize, message.len(), 0, 0);
    loop {
        sys(EXIT, code, 0, 0, 0, 0);
    }
}

struct File(usize);

impl Disk for File {
    fn read(&mut self, at: u32, buf: &mut [u8]) -> usize {
        sys_at(PREAD, self.0, buf.as_mut_ptr() as usize, buf.len(), at).max(0) as usize
    }
    fn write(&mut self, at: u32, data: &[u8]) -> bool {
        sys_at(PWRITE, self.0, data.as_ptr() as usize, data.len(), at) == data.len() as isize
            && sys(FDATASYNC, self.0, 0, 0, 0, 0) == 0
    }
}

fn clock(id: usize) -> (u64, u64) {
    let mut t = [0u64; 2];
    sys(CLOCK, id, t.as_mut_ptr() as usize, 0, 0, 0);
    let [secs, nanos] = t;
    (secs, nanos / 1_000_000)
}

fn send(port: usize, mut data: &[u8]) {
    while !data.is_empty() {
        let n = sys(WRITE, port, data.as_ptr() as usize, data.len(), 0, 0);
        match data.get(n.max(0) as usize..) {
            Some(rest) if n > 0 => data = rest,
            _ => exit(b"radio: write failed\n", 1),
        }
    }
}

/// `a.b.c.d:port` as a socket address.
fn address(s: &[u8]) -> Option<[u8; 16]> {
    let (mut out, mut part, mut n) = ([2u8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0], 0usize, 0u32);
    for c in s {
        match c {
            b'0'..=b'9' => n = (n * 10 + (c - b'0') as u32).min(99_999),
            b'.' | b':' if part < 4 && n < 256 && (*c == b':') == (part == 3) => {
                *out.get_mut(4 + part)? = n as u8;
                part += 1;
                n = 0;
            }
            _ => return None,
        }
    }
    out[2] = (n >> 8) as u8;
    out[3] = n as u8;
    (part == 4 && n > 0 && n < 65_536).then_some(out)
}

fn open(path: *const u8, flags: usize) -> usize {
    // Readable only by its owner
    let fd = sys(OPENAT, HERE, path as usize, flags, 0o600, 0);
    if fd < 0 { exit(b"can't open the log or the radio\n", 1) } else { fd as usize }
}

fn connect(name: *const u8, text: &[u8]) -> usize {
    if let Some(a) = address(text) {
        let fd = sys(SOCKET, 2, 1, 0, 0, 0);
        if fd < 0 || sys(CONNECT, fd as usize, a.as_ptr() as usize, 16, 0, 0) != 0 {
            exit(b"radio: can't connect\n", 1);
        }
        return fd as usize;
    }
    // O_RDWR | O_NOCTTY
    let fd = open(name, 0o402);
    // Raw bytes, 115200 baud, 8 bits, no modem lines (B115200 CS8 CREAD CLOCAL)
    let mut t = [0u32; 9];
    t[2] = 0o10002 | 0o60 | 0o200 | 0o4000;
    // Return from a read as soon as one byte arrived: c_cc[VMIN] = 1
    t[5] = 1 << 24;
    sys(IOCTL, fd, 0x5402, addr_of!(t) as usize, 0, 0);
    fd
}

/// From here on the kernel kills the program if it tries anything but these:
/// no opening files, no new connections, no starting programs, no memory.
fn lock_down() {
    const ALLOWED: [usize; 8] = [READ, WRITE, PREAD, PWRITE, PPOLL, FDATASYNC, CLOCK, EXIT];
    const fn op(code: u16, yes: u8, no: u8, k: u32) -> u64 {
        code as u64 | (yes as u64) << 16 | (no as u64) << 24 | (k as u64) << 32
    }
    const FILTER: [u64; 13] = {
        let mut f = [0; 13];
        f[0] = op(0x20, 0, 0, 4); // load the architecture
        f[1] = op(0x15, 0, 9, ARCH); // must be this one
        f[2] = op(0x20, 0, 0, 0); // load the call number
        let mut i = 0;
        while i < 8 {
            f[3 + i] = op(0x15, 8 - i as u8, 0, ALLOWED[i] as u32);
            i += 1;
        }
        f[11] = op(0x06, 0, 0, 0x8000_0000); // kill
        f[12] = op(0x06, 0, 0, 0x7FFF_0000); // allow
        f
    };
    let program = [13usize, FILTER.as_ptr() as usize];
    // No new privileges, then the filter
    let ok = sys(PRCTL, 38, 1, 0, 0, 0) == 0 && sys(PRCTL, 22, 2, addr_of!(program) as usize, 0, 0) == 0;
    if !ok {
        exit(b"can't lock down\n", 1);
    }
}

extern "C" fn start(stack: *const usize) -> ! {
    static mut NODE: Node = Node::new();
    // SAFETY: Linux puts the argument count and pointers here, each ending in
    // a zero byte. `NODE` is used once, by the only thread.
    let (count, node) = unsafe { (*stack, &mut *addr_of_mut!(NODE)) };
    let arg = |i: usize| unsafe {
        let p = *stack.add(1 + i) as *const u8;
        let mut n = 0;
        while *p.add(n) != 0 {
            n += 1;
        }
        (p, core::slice::from_raw_parts(p, n))
    };
    if count < 3 {
        exit(b"nanobbs <log file> <serial device or a.b.c.d:port>\n", 2);
    }
    // O_RDWR | O_CREAT
    let mut disk = File(open(arg(1).0, 0o102));
    let (name, text) = arg(2);
    let port = connect(name, text);
    let mut seed = 0u32;
    sys(GETRANDOM, addr_of_mut!(seed) as usize, 4, 0, 0, 0);
    node.boot(&mut disk, seed);
    if node.log_size() > COMPACT_OVER {
        let mut name = Buf::<256>::new();
        if !(name.put(arg(1).1) && name.put(b".new\0")) {
            exit(b"the log's name is too long\n", 2);
        }
        let new = name.get().as_ptr();
        // O_RDWR | O_CREAT | O_TRUNC
        let mut fresh = File(open(new, 0o1102));
        let ok = node.compact(&mut disk, &mut fresh, u32::MAX)
            && sys(RENAMEAT, HERE, new as usize, HERE, arg(1).0 as usize, 0) == 0;
        if !ok {
            exit(b"can't tidy the log\n", 1);
        }
        disk = fresh;
    }
    lock_down();

    let (first, _) = clock(1);
    let now = || {
        let (secs, ms) = clock(1);
        Now { ms: secs.saturating_sub(first) * 1000 + ms, unix: clock(0).0 as u32 }
    };
    let mut buf = [0u8; 256];
    let mut quiet = false;
    while node.alive {
        let mut out = Buf::new();
        let wait = node.tick(now(), quiet, &mut disk, &mut out);
        send(port, out.get());
        let mut poll = [port as u64 | 1 << 32];
        let mut time = [(wait / 1000) as u64, (wait % 1000) as u64 * 1_000_000];
        quiet = sys(PPOLL, addr_of_mut!(poll) as usize, 1, addr_of_mut!(time) as usize, 0, 0) == 0;
        if quiet {
            continue;
        }
        let n = sys(READ, port, buf.as_mut_ptr() as usize, buf.len(), 0, 0);
        let Some(data) = buf.get(..n.max(0) as usize).filter(|d| !d.is_empty()) else { break };
        let mut out = Buf::new();
        node.receive(data, now(), &mut disk, &mut out, &mut Buf::new());
        send(port, out.get());
    }
    exit(b"radio: connection lost\n", 1)
}
