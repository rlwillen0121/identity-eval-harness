//! LMDB's macOS lock semaphores for one isolated fixture environment.
//!
//! On macOS LMDB guards its reader table and write lock with two POSIX named semaphores,
//! `/MDBr<enc>` and `/MDBw<enc>`, named from the environment's `lock.mdb` device and inode.
//! It unlinks them only when the environment closes cleanly, so a server that dies without
//! closing leaks both system-wide until reboot, and once `kern.posix.sem.max` is reached no
//! LMDB environment on the machine can open. After the fixture's server has exited, and
//! before its private directory is removed, the fixture unlinks the two names derived from
//! its own lock file. While that file exists its inode is the fixture's, so no other
//! environment's names can be touched. Elsewhere LMDB keeps its locks inside the lock file
//! and this is a no-op. The system calls live behind the safe `ib_posix_sem` API.

/// LMDB's `mdb_hash_enc`: the 64-bit FNV-1a hash of the in-memory
/// `struct { dev_t dev; ino_t ino; }` (Darwin: 4-byte `dev_t`, 4 padding bytes, 8-byte
/// `ino_t`), written little-end first in base 85, up to 10 digits, stopping at zero.
#[cfg(any(test, target_os = "macos"))]
pub(super) fn semaphore_names(dev: u64, ino: u64) -> [String; 2] {
    const DIGITS: &[u8; 85] =
        b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz!#$%&()*+-;<=>?@^_`{|}~";
    let mut id = [0u8; 16];
    // `st_dev` is a 32-bit `dev_t`; std widens it to u64, so keep its low 32 bits.
    id[..4].copy_from_slice(&(dev as u32).to_ne_bytes());
    id[8..].copy_from_slice(&ino.to_ne_bytes());
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in id {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    let mut encoded = String::new();
    while hash != 0 && encoded.len() < 10 {
        encoded.push(char::from(DIGITS[(hash % 85) as usize]));
        hash /= 85;
    }
    [format!("/MDBr{encoded}"), format!("/MDBw{encoded}")]
}

/// The two semaphore names of the environment whose lock file is `lock`, or none when the
/// environment was never created.
#[cfg(target_os = "macos")]
pub(super) fn names_for_lock_file(lock: &std::path::Path) -> std::io::Result<Option<[String; 2]>> {
    use std::os::unix::fs::MetadataExt;
    match std::fs::symlink_metadata(lock) {
        Ok(meta) => Ok(Some(semaphore_names(meta.dev(), meta.ino()))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Unlinks both semaphores of the environment whose lock file is `lock`. Call only after
/// every process that had the environment open has exited. A name that is already gone
/// (the clean-close path) is not an error.
#[cfg(target_os = "macos")]
pub(super) fn release(lock: &std::path::Path) -> std::io::Result<()> {
    if let Some(names) = names_for_lock_file(lock)? {
        for name in names {
            ib_posix_sem::unlink(&name)?;
        }
    }
    Ok(())
}
#[cfg(not(target_os = "macos"))]
pub(super) fn release(_lock: &std::path::Path) -> std::io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::semaphore_names;
    /// Expected values from the reference C formula (FNV-1a over `{ dev_t; ino_t }`,
    /// little-end-first base 85), checked against names LMDB left on this platform.
    #[test]
    #[cfg(target_endian = "little")]
    fn lock_semaphore_names_follow_lmdb_hash_encoding() {
        assert_eq!(
            semaphore_names(16_777_232, 123_456_789),
            ["/MDBrg{D_=byCg+", "/MDBwg{D_=byCg+"]
        );
        assert_eq!(
            semaphore_names(16_777_234, 98_765_432_101),
            ["/MDBr@9@kdQ6XnS", "/MDBw@9@kdQ6XnS"]
        );
        assert_eq!(
            semaphore_names(0, 0),
            ["/MDBr1(O_`DkyTg", "/MDBw1(O_`DkyTg"]
        );
        // std widens Darwin's signed 32-bit st_dev with sign extension; only its low
        // 32 bits are part of the hashed struct.
        assert_eq!(
            semaphore_names(0xffff_ffff_0100_0010, 123_456_789),
            semaphore_names(16_777_232, 123_456_789)
        );
    }
}
