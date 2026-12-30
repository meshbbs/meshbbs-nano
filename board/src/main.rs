//! NanoBBS on Linux without an operating system library: a handful of
//! system calls, then a filter that forbids every other one.
//!
//!     nanobbs <log file> <serial device or a.b.c.d:port>
#![cfg_attr(target_os = "none", no_std, no_main)]

#[cfg(target_os = "none")]
mod bare;

#[cfg(not(target_os = "none"))]
fn main() {
    use board::{Buf, Disk, Node, Now};
    use std::io::{Read, Write};
    use std::os::unix::fs::FileExt;
    struct File(std::fs::File);
    impl Disk for File {
        fn read(&mut self, at: u32, buf: &mut [u8]) -> usize {
            self.0.read_at(buf, at as u64).unwrap_or(0)
        }
        fn write(&mut self, at: u32, data: &[u8]) -> bool {
            self.0.write_all_at(data, at as u64).is_ok()
        }
    }
    let a: Vec<String> = std::env::args().collect();
    let file = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(&a[1]);
    let mut disk = File(file.unwrap());
    let mut port = std::net::TcpStream::connect(&a[2]).unwrap();
    let clock = std::time::Instant::now();
    let now = || Now {
        ms: clock.elapsed().as_millis() as u64,
        unix: std::time::UNIX_EPOCH.elapsed().unwrap().as_secs() as u32,
    };
    let mut node = Box::new(Node::new());
    node.boot(&mut disk, std::process::id());
    let mut buf = [0; 256];
    let mut quiet = false;
    while node.alive {
        let mut out = Buf::new();
        let wait = node.tick(now(), quiet, &mut disk, &mut out);
        quiet = false;
        port.write_all(out.get()).unwrap();
        port.set_read_timeout(Some(std::time::Duration::from_millis(wait as u64))).unwrap();
        match port.read(&mut buf) {
            Ok(0) => return,
            Ok(n) => {
                let mut out = Buf::new();
                node.receive(&buf[..n], now(), &mut disk, &mut out, &mut Buf::new());
                port.write_all(out.get()).unwrap();
            }
            Err(_) => quiet = true,
        }
    }
}
