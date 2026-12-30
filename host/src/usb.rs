//! The stick through Linux' usbfs, without any library.

use std::ffi::{c_int, c_ulong, c_void};
use std::fs::{self, File, OpenOptions};
use std::os::fd::AsRawFd;
use std::path::PathBuf;
use std::time::{Duration, Instant};

pub type R<T> = Result<T, String>;
pub type Id = (u16, u16);
/// Boot ROM of the Myriad 2.
pub const ROM: Id = (0x03E7, 0x2150);
/// A stick that runs the stock firmware.
pub const STOCK: Id = (0x03E7, 0xF63B);
/// Our own firmware.
pub const OURS: Id = (0x1209, 0x0001);

extern "C" {
    fn ioctl(fd: c_int, request: c_ulong, ...) -> c_int;
}

#[repr(C)]
struct Bulk {
    ep: u32,
    len: u32,
    timeout_ms: u32,
    data: *mut c_void,
}
const USBDEVFS_BULK: c_ulong = 0xC018_5502;
const USBDEVFS_CLAIMINTERFACE: c_ulong = 0x8004_550F;
/// Largest piece one call may move.
const PIECE: usize = 16 * 1024;

fn number(dir: &std::path::Path, file: &str, radix: u32) -> Option<u32> {
    u32::from_str_radix(fs::read_to_string(dir.join(file)).ok()?.trim(), radix).ok()
}

/// Device nodes with this id.
pub fn find(id: Id) -> Vec<PathBuf> {
    let list = fs::read_dir("/sys/bus/usb/devices").into_iter().flatten().flatten();
    list.map(|e| e.path())
        .filter(|d| {
            number(d, "idVendor", 16) == Some(id.0 as u32) && number(d, "idProduct", 16) == Some(id.1 as u32)
        })
        .filter_map(|d| {
            Some(format!("/dev/bus/usb/{:03}/{:03}", number(&d, "busnum", 10)?, number(&d, "devnum", 10)?).into())
        })
        .collect()
}

pub fn wait_for(id: Id, limit: Duration) -> R<PathBuf> {
    let start = Instant::now();
    loop {
        if let Some(p) = find(id).pop() {
            return Ok(p);
        }
        if start.elapsed() > limit {
            return Err(format!("no {:04x}:{:04x} on the USB bus after {} s", id.0, id.1, limit.as_secs()));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

pub struct Usb {
    file: File,
}

impl Usb {
    /// Open and claim interface 0; tries for a few seconds, udev may still be setting the permissions.
    pub fn open(path: &PathBuf) -> R<Usb> {
        let start = Instant::now();
        let file = loop {
            match OpenOptions::new().read(true).write(true).open(path) {
                Ok(f) => break f,
                Err(e) if start.elapsed() > Duration::from_secs(3) => return Err(format!("{}: {e}", path.display())),
                Err(_) => std::thread::sleep(Duration::from_millis(100)),
            }
        };
        let interface: u32 = 0;
        // SAFETY: the kernel reads one u32 from the pointer, which lives through the call.
        if unsafe { ioctl(file.as_raw_fd(), USBDEVFS_CLAIMINTERFACE, &interface as *const u32) } < 0 {
            return Err(format!("claim {}: {}", path.display(), std::io::Error::last_os_error()));
        }
        Ok(Usb { file })
    }

    fn bulk(&self, ep: u32, data: &mut [u8], timeout: Duration) -> R<usize> {
        let mut b = Bulk {
            ep,
            len: data.len() as u32,
            timeout_ms: timeout.as_millis() as u32,
            data: data.as_mut_ptr().cast(),
        };
        // SAFETY: `b` describes `data`, a live and exclusive buffer of that length.
        let n = unsafe { ioctl(self.file.as_raw_fd(), USBDEVFS_BULK, &mut b as *mut Bulk) };
        usize::try_from(n).map_err(|_| format!("USB endpoint {ep:#04x}: {}", std::io::Error::last_os_error()))
    }

    pub fn send(&self, data: &[u8]) -> R<()> {
        let mut copy = data.to_vec();
        for piece in copy.chunks_mut(PIECE) {
            let mut at = 0;
            while at < piece.len() {
                match self.bulk(0x01, &mut piece[at..], Duration::from_secs(3))? {
                    0 => return Err("USB: nothing sent".into()),
                    n => at += n,
                }
            }
        }
        Ok(())
    }

    /// `n` bytes, unless the device ends the transfer before.
    pub fn receive_long(&self, n: usize, timeout: Duration) -> R<Vec<u8>> {
        let mut buf = vec![0; n];
        let mut at = 0;
        while at < n {
            let end = n.min(at + PIECE);
            let got = self.bulk(0x81, &mut buf[at..end], timeout)?;
            at += got;
            if at < end {
                break;
            }
        }
        buf.truncate(at);
        Ok(buf)
    }

    pub fn receive(&self, timeout: Duration) -> R<Vec<u8>> {
        let mut buf = vec![0; 512];
        let n = self.bulk(0x81, &mut buf, timeout)?;
        buf.truncate(n);
        Ok(buf)
    }
}
