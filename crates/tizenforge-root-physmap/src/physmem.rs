//! Physical page mapping through a device node.

use std::ffi::CString;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::ptr;

pub(crate) const PROT_RW: i32 = 3;
pub(crate) const O_RDWR: i32 = libc::O_RDWR;
pub(crate) const O_NONBLOCK: i32 = libc::O_NONBLOCK;
pub(crate) const O_CLOEXEC: i32 = libc::O_CLOEXEC;

pub(crate) type MemResult<T> = Result<T, String>;

fn last_errno() -> i32 {
    io::Error::last_os_error().raw_os_error().unwrap_or(0)
}

/// Opens a device node and returns its descriptor.
pub(crate) fn open_node(path: &str, flags: i32) -> Result<OwnedFd, i32> {
    let Ok(path) = CString::new(path) else {
        return Err(libc::EINVAL);
    };
    // SAFETY: path is a valid C string and open has no other precondition.
    let fd = unsafe { libc::open(path.as_ptr(), flags) };
    if fd < 0 {
        return Err(last_errno());
    }
    // SAFETY: fd is a new descriptor that nothing else owns.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

/// One way a device node maps a physical page.
#[derive(Clone, Debug)]
pub(crate) struct MapStrategy {
    pub name: &'static str,
    pub path: Option<String>,
    pub fixed: usize,
    pub prot: i32,
    pub flags: i32,
    pub reopen: bool,
}

/// Maps `page` at `fixed` address and returns the mapping pointer.
fn map_phys_page(
    fd: RawFd,
    fixed: usize,
    prot: i32,
    flags: i32,
    page: u32,
) -> Result<*mut u8, i32> {
    let pointer = map_raw(fd, fixed, prot, flags, page);
    if pointer.is_null() {
        return Err(last_errno());
    }
    Ok(pointer)
}

#[cfg(target_arch = "arm")]
fn map_raw(fd: RawFd, fixed: usize, prot: i32, flags: i32, page: u32) -> *mut u8 {
    // SAFETY: mmap2 takes the page-aligned offset in pages and has no other precondition.
    let result = unsafe {
        libc::syscall(
            libc::SYS_mmap2,
            fixed as libc::c_ulong,
            0x1000usize as libc::c_ulong,
            prot as libc::c_ulong,
            flags as libc::c_ulong,
            fd as libc::c_long,
            (page >> 12) as libc::c_ulong,
        )
    };
    // The glibc syscall wrapper stores the error in errno and returns -1. A valid mapping on 32-bit ARM
    // can have the high bit set and must not count as an error.
    if result == -1 {
        return ptr::null_mut();
    }
    result as usize as *mut u8
}

#[cfg(not(target_arch = "arm"))]
fn map_raw(fd: RawFd, fixed: usize, prot: i32, flags: i32, page: u32) -> *mut u8 {
    // SAFETY: mmap reads a valid descriptor or none and a 64-bit byte offset on this target.
    let result = unsafe {
        libc::mmap(
            fixed as *mut libc::c_void,
            0x1000,
            prot,
            flags,
            fd,
            libc::off_t::from(page),
        )
    };
    if result == libc::MAP_FAILED {
        return ptr::null_mut();
    }
    result as *mut u8
}

/// Unmaps one page.
pub(crate) fn unmap(pointer: *mut u8) {
    if !pointer.is_null() {
        // SAFETY: the pointer is a live one-page mapping that this code owns.
        unsafe { libc::munmap(pointer as *mut libc::c_void, 0x1000) };
    }
}

/// Copies the first 16 bytes of a page and unmaps it.
fn map_read_header(
    fd: RawFd,
    fixed: usize,
    prot: i32,
    flags: i32,
    page: u32,
) -> Result<[u8; 16], i32> {
    let pointer = map_phys_page(fd, fixed, prot, flags, page)?;
    let mut header = [0u8; 16];
    // SAFETY: the mapping is one live page and header is a writable 16-byte buffer.
    unsafe { ptr::copy_nonoverlapping(pointer, header.as_mut_ptr(), header.len()) };
    unmap(pointer);
    Ok(header)
}

/// Maps one page with `strategy`, optionally copies 16 header bytes, and unmaps it.
pub(crate) fn map_page(
    fd: RawFd,
    strategy: &MapStrategy,
    page: u32,
    header: Option<&mut [u8; 16]>,
) -> Result<(), i32> {
    let mut reopen_fd: Option<OwnedFd> = None;
    let use_fd = if strategy.reopen {
        let Some(path) = strategy.path.as_deref() else {
            return Err(libc::EINVAL);
        };
        let opened = open_node(path, O_NONBLOCK | O_CLOEXEC)?;
        let raw = opened.as_raw_fd();
        reopen_fd = Some(opened);
        raw
    } else {
        fd
    };
    let result = map_phys_page(use_fd, strategy.fixed, strategy.prot, strategy.flags, page);
    if let Ok(pointer) = result {
        if let Some(header) = header {
            // SAFETY: the mapping is one live page and header is a writable 16-byte buffer.
            unsafe { ptr::copy_nonoverlapping(pointer, header.as_mut_ptr(), header.len()) };
        }
        unmap(pointer);
    }
    drop(reopen_fd);
    result.map(|_| ())
}

/// Reads and writes physical pages through one device node and strategy.
pub(crate) struct PhysMem {
    fd: Option<OwnedFd>,
    strategy: MapStrategy,
    cur_base: u32,
    cur_ptr: *mut u8,
    last_errno: i32,
}

impl PhysMem {
    pub(crate) fn new(fd: OwnedFd, strategy: MapStrategy) -> Self {
        PhysMem {
            fd: Some(fd),
            strategy,
            cur_base: 0,
            cur_ptr: ptr::null_mut(),
            last_errno: 0,
        }
    }

    fn ensure(&mut self, phys: u32) -> MemResult<()> {
        let page = phys & 0xffff_f000;
        if !self.cur_ptr.is_null() && self.cur_base == page {
            return Ok(());
        }
        if !self.cur_ptr.is_null() {
            unmap(self.cur_ptr);
            self.cur_ptr = ptr::null_mut();
            self.cur_base = 0;
        }
        if self.strategy.reopen {
            self.fd = None;
            let Some(path) = self.strategy.path.as_deref() else {
                return Err("reopen without a path".to_string());
            };
            match open_node(path, O_NONBLOCK | O_CLOEXEC) {
                Ok(fd) => self.fd = Some(fd),
                Err(error) => {
                    self.last_errno = error;
                    return Err(format!("reopen {path} errno={error}"));
                }
            }
        }
        let fd = self.fd.as_ref().map(AsRawFd::as_raw_fd).unwrap_or(-1);
        match map_phys_page(
            fd,
            self.strategy.fixed,
            self.strategy.prot,
            self.strategy.flags,
            page,
        ) {
            Ok(pointer) => {
                self.cur_base = page;
                self.cur_ptr = pointer;
                self.last_errno = 0;
                Ok(())
            }
            Err(error) => {
                self.last_errno = error;
                Err(format!(
                    "mmap({} 0x{:08x}) errno={error}",
                    self.strategy.name, page
                ))
            }
        }
    }

    pub(crate) fn read32(&mut self, phys: u32) -> MemResult<u32> {
        self.ensure(phys)?;
        let offset = (phys & 0xfff) as usize;
        // SAFETY: cur_ptr points to a live page and offset is inside it.
        let value = unsafe { ptr::read_unaligned(self.cur_ptr.add(offset) as *const u32) };
        Ok(u32::from_le(value))
    }

    pub(crate) fn read_bytes(&mut self, phys: u32, count: usize) -> MemResult<Vec<u8>> {
        let mut data = vec![0u8; count];
        let mut done = 0;
        while done < count {
            let current = phys.wrapping_add(done as u32);
            self.ensure(current)?;
            let offset = (current & 0xfff) as usize;
            let available = 0x1000 - offset;
            let length = (count - done).min(available);
            // SAFETY: cur_ptr points to a live page and the copy stays inside it.
            unsafe {
                ptr::copy_nonoverlapping(
                    self.cur_ptr.add(offset),
                    data.as_mut_ptr().add(done),
                    length,
                )
            };
            done += length;
        }
        Ok(data)
    }

    pub(crate) fn write_bytes(&mut self, phys: u32, data: &[u8]) -> MemResult<()> {
        let mut done = 0;
        while done < data.len() {
            let current = phys.wrapping_add(done as u32);
            self.ensure(current)?;
            let offset = (current & 0xfff) as usize;
            let available = 0x1000 - offset;
            let length = (data.len() - done).min(available);
            // SAFETY: cur_ptr points to a live page and the copy stays inside it.
            unsafe {
                ptr::copy_nonoverlapping(data.as_ptr().add(done), self.cur_ptr.add(offset), length)
            };
            done += length;
        }
        Ok(())
    }

    pub(crate) fn flush_map(&mut self) {
        if !self.cur_ptr.is_null() {
            unmap(self.cur_ptr);
            self.cur_ptr = ptr::null_mut();
            self.cur_base = 0;
        }
    }
}

impl Drop for PhysMem {
    fn drop(&mut self) {
        self.flush_map();
    }
}

/// Reads the first 16 bytes of a physical page with `strategy` at an explicit descriptor.
pub(crate) fn read_header(fd: RawFd, strategy: &MapStrategy, page: u32) -> Result<[u8; 16], i32> {
    map_read_header(fd, strategy.fixed, strategy.prot, strategy.flags, page)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_flags_match_the_linux_definitions() {
        assert_eq!(libc::MAP_FIXED, 0x10);
        assert_eq!(libc::MAP_SHARED, 1);
        assert_eq!(libc::MAP_PRIVATE, 2);
        assert_eq!(O_NONBLOCK, 0x800);
        assert_eq!(O_CLOEXEC, 0x80000);
    }
}
