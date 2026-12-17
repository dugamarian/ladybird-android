/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The anonymous files that carry the payloads of socket messages too large for a frame.
//!
//! On Linux the sender seals the file once it has written the payload, and the receiver maps it rather than copying it:
//! a sealed file can't change, shrink or grow, so the mapping holds what the sender wrote, and reading it can't fault.

#![allow(unsafe_code)]

#[cfg(any(target_os = "linux", target_os = "android"))]
use std::io;
#[cfg(any(target_os = "linux", target_os = "android"))]
use std::os::fd::OwnedFd;

#[cfg(any(target_os = "linux", target_os = "android"))]
const SEALS_OF_A_PAYLOAD: libc::c_int = libc::F_SEAL_WRITE | libc::F_SEAL_SHRINK | libc::F_SEAL_GROW;

/// Keeps anything from changing the file from now on, so that a receiver may map it.
#[cfg(any(target_os = "linux", target_os = "android"))]
pub(crate) fn seal(file: &std::fs::File) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    // NB: F_ADD_SEALS only changes the seals of the owned file.
    if unsafe {
        libc::fcntl(
            file.as_raw_fd(),
            libc::F_ADD_SEALS,
            SEALS_OF_A_PAYLOAD | libc::F_SEAL_SEAL,
        )
    } < 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// A read-only mapping of the start of a sealed file, which the mapping keeps alive.
#[cfg(any(target_os = "linux", target_os = "android"))]
pub struct MappedPayload {
    address: std::ptr::NonNull<u8>,
    size: usize,
}

// SAFETY: The mapping is read-only, and the file under it can't change.
#[cfg(any(target_os = "linux", target_os = "android"))]
unsafe impl Send for MappedPayload {}
// SAFETY: As above.
#[cfg(any(target_os = "linux", target_os = "android"))]
unsafe impl Sync for MappedPayload {}

#[cfg(any(target_os = "linux", target_os = "android"))]
impl MappedPayload {
    /// Maps the first `size` bytes of a file that its sender sealed, and refuses one that is unsealed or too small.
    pub(crate) fn map(file: OwnedFd, size: usize) -> io::Result<Self> {
        use std::os::fd::AsRawFd;
        if size == 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "empty payload file"));
        }
        // NB: F_GET_SEALS only reads the seals of the owned file.
        let seals = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GET_SEALS) };
        if seals < 0 {
            return Err(io::Error::last_os_error());
        }
        if seals & SEALS_OF_A_PAYLOAD != SEALS_OF_A_PAYLOAD {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "unsealed payload file"));
        }
        // NB: fstat() rather than the standard library's metadata(), which tries statx() first, and the sandboxes of
        //     the helper processes allow only the former.
        let mut status: libc::stat = unsafe { std::mem::zeroed() };
        // NB: The call writes the status of the owned file to the local.
        if unsafe { libc::fstat(file.as_raw_fd(), &raw mut status) } < 0 {
            return Err(io::Error::last_os_error());
        }
        // NB: The mapping would keep the rest of a longer file alive for as long as the message waits.
        if status.st_size as u64 != size as u64 {
            return Err(io::Error::from(io::ErrorKind::InvalidData));
        }
        // NB: Reading a page of hugetlbfs that the sender never wrote allocates a huge page, and fails with SIGBUS if
        //     none is left, but SEEK_HOLE finds no holes there.
        let mut file_system: libc::statfs = unsafe { std::mem::zeroed() };
        // NB: The call writes the file system of the owned file to the local.
        if unsafe { libc::fstatfs(file.as_raw_fd(), &raw mut file_system) } < 0 {
            return Err(io::Error::last_os_error());
        }
        if file_system.f_type as u32 == libc::HUGETLBFS_MAGIC as u32 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "payload file in hugetlbfs"));
        }
        // NB: Reading a hole through the mapping has to allocate a page, and fails with SIGBUS if it can't. The sender
        //     writes the whole payload, so a file with holes is refused.
        // NB: lseek() only reads where the owned file's first hole is.
        let first_hole = unsafe { libc::lseek(file.as_raw_fd(), 0, libc::SEEK_HOLE) };
        if first_hole < 0 {
            return Err(io::Error::last_os_error());
        }
        if (first_hole as u64) < size as u64 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "payload file with holes"));
        }
        // NB: The call maps the owned file read-only, and the mapping keeps the file once the descriptor is closed.
        let map = |flags| unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                size,
                libc::PROT_READ,
                flags,
                file.as_raw_fd(),
                0,
            )
        };
        let mut address = map(libc::MAP_SHARED);
        // NB: Before Linux 6.7, a write-sealed file can't be mapped shared even read-only, which Android's kernels still
        //     do. The seal keeps the file from changing, so a private mapping reads the same bytes.
        if address == libc::MAP_FAILED && io::Error::last_os_error().raw_os_error() == Some(libc::EPERM) {
            address = map(libc::MAP_PRIVATE);
        }
        if address == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            address: std::ptr::NonNull::new(address.cast()).expect("a successful mmap() is not null"),
            size,
        })
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
impl AsRef<[u8]> for MappedPayload {
    fn as_ref(&self) -> &[u8] {
        // SAFETY: The mapping has size readable bytes until this is dropped, and its file can't change or shrink.
        unsafe { ak::slice_from_raw_parts(self.address.as_ptr(), self.size) }
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
impl Drop for MappedPayload {
    fn drop(&mut self) {
        // NB: This owns the mapping, which nothing reads afterwards.
        unsafe { libc::munmap(self.address.as_ptr().cast(), self.size) };
    }
}

/// A payload file as a peer that does not seal it would send it.
#[cfg(all(test, target_os = "linux"))]
pub(crate) fn create_unsealed_file_holding(bytes: &[u8]) -> std::fs::File {
    use std::io::Write;
    let mut file = std::fs::File::from(libcore_rust::system::create_anonymous_file().unwrap());
    file.write_all(bytes).unwrap();
    file
}
