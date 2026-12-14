//! Safe existence check and unlink for POSIX named semaphores.
//!
//! Only macOS is implemented, where LMDB keeps its lock mutexes in named semaphores that
//! outlive a process that never closed its environment. Elsewhere both calls validate the
//! name and return `Ok(false)` without touching the system.

use std::io;

/// Longest accepted name in bytes, leading slash included (Darwin `PSEMNAMLEN`).
pub const MAX_NAME_LEN: usize = 31;

/// A name is one slash followed by 1..=30 bytes, with no further slash and no NUL.
fn validate(name: &str) -> io::Result<()> {
    let rest = name
        .strip_prefix('/')
        .ok_or_else(|| invalid("must start with '/'"))?;
    if rest.is_empty() || name.len() > MAX_NAME_LEN {
        return Err(invalid("length out of range"));
    }
    if rest.bytes().any(|b| b == b'/' || b == 0) {
        return Err(invalid("holds '/' or NUL after the leading slash"));
    }
    Ok(())
}
fn invalid(reason: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        format!("invalid POSIX semaphore name: {reason}"),
    )
}

/// Removes the named semaphore. `Ok(true)` when it existed, `Ok(false)` when it did not.
pub fn unlink(name: &str) -> io::Result<bool> {
    validate(name)?;
    imp::unlink(name)
}

/// Whether the named semaphore exists: opening it without `O_CREAT` fails with ENOENT
/// exactly when it does not. The handle is closed again at once.
pub fn exists(name: &str) -> io::Result<bool> {
    validate(name)?;
    imp::exists(name)
}

#[cfg(target_os = "macos")]
mod imp {
    use std::{ffi::CString, io};
    fn c_name(name: &str) -> io::Result<CString> {
        CString::new(name).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))
    }
    pub(super) fn unlink(name: &str) -> io::Result<bool> {
        let name = c_name(name)?;
        // SAFETY: `name` is a valid NUL-terminated string that outlives the call, and
        // sem_unlink only reads it.
        #[allow(unsafe_code)]
        let status = unsafe { libc::sem_unlink(name.as_ptr()) };
        if status == 0 {
            return Ok(true);
        }
        let error = io::Error::last_os_error();
        match error.raw_os_error() {
            Some(libc::ENOENT) => Ok(false),
            _ => Err(error),
        }
    }
    pub(super) fn exists(name: &str) -> io::Result<bool> {
        let name = c_name(name)?;
        // SAFETY: `name` is a valid NUL-terminated string that outlives the call; without
        // O_CREAT, sem_open reads no variadic arguments.
        #[allow(unsafe_code)]
        let sem = unsafe { libc::sem_open(name.as_ptr(), 0) };
        if sem == libc::SEM_FAILED {
            let error = io::Error::last_os_error();
            return match error.raw_os_error() {
                Some(libc::ENOENT) => Ok(false),
                _ => Err(error),
            };
        }
        // SAFETY: `sem` is a valid handle this call just opened and closes exactly once.
        #[allow(unsafe_code)]
        unsafe {
            libc::sem_close(sem);
        }
        Ok(true)
    }
}

#[cfg(not(target_os = "macos"))]
mod imp {
    use std::io;
    pub(super) fn unlink(_name: &str) -> io::Result<bool> {
        Ok(false)
    }
    pub(super) fn exists(_name: &str) -> io::Result<bool> {
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn names_are_validated_before_any_system_call() {
        for bad in [
            "",
            "/",
            "MDBr1",
            "/a/b",
            "/a\0b",
            &format!("/{}", "x".repeat(31)),
        ] {
            assert_eq!(
                unlink(bad).unwrap_err().kind(),
                io::ErrorKind::InvalidInput,
                "{bad:?}"
            );
            assert_eq!(exists(bad).unwrap_err().kind(), io::ErrorKind::InvalidInput);
        }
        let longest = format!("/{}", "x".repeat(30));
        assert!(validate(&longest).is_ok());
    }
    #[test]
    fn an_absent_name_neither_exists_nor_unlinks() {
        // A random name, so a concurrent run cannot have created it.
        let mut bytes = [0u8; 8];
        std::io::Read::read_exact(
            &mut std::fs::File::open("/dev/urandom").unwrap(),
            &mut bytes,
        )
        .unwrap();
        let name = format!("/ibps{:016x}", u64::from_ne_bytes(bytes));
        assert!(!exists(&name).unwrap());
        assert!(!unlink(&name).unwrap());
    }
}
