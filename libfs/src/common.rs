/*
 * Copyright © 2018, Steve Smith <tarkasteve@gmail.com>
 *
 * This program is free software: you can redistribute it and/or
 * modify it under the terms of the GNU General Public License version
 * 3 as published by the Free Software Foundation.
 *
 * This program is distributed in the hope that it will be useful, but
 * WITHOUT ANY WARRANTY; without even the implied warranty of
 * MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the GNU
 * General Public License for more details.
 *
 * You should have received a copy of the GNU General Public License
 * along with this program.  If not, see <https://www.gnu.org/licenses/>.
 */


use log::{debug, warn};
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fs::{self, File, FileTimes, Metadata};
use std::io::{ErrorKind, Read, Write};
use std::os::unix::fs::{fchown, MetadataExt, PermissionsExt};
use std::path::Path;
use rustix::fs::{fsync, ftruncate, utimensat, AtFlags, Timespec, Timestamps, CWD};
use rustix::io::{pread, pwrite};
use std::cmp;
use xattr::FileExt;

use crate::errors::{Result, Error};
use crate::{Extent, XATTR_SUPPORTED, copy_sparse, probably_sparse, copy_file_bytes};

pub fn copy_xattr(infd: &File, outfd: &File) -> Result<()> {
    if XATTR_SUPPORTED {
        debug!("Starting xattr copy...");
        for attr in infd.list_xattr()? {
            match infd.get_xattr(&attr) {
                Ok(Some(val)) => {
                    debug!("Copy xattr {attr:?}");
                    if let Err(e) = outfd.set_xattr(&attr, val.as_slice()) {
                        warn!("Failed to set xattr {attr:?} on {outfd:?}: {e}");
                    }
                }
                Ok(None) => {}
                Err(e) => {
                    warn!("Failed to get xattr {attr:?} from {infd:?}: {e}");
                }
            }
        }
    }
    Ok(())
}

/// Mask `S_ISUID` (`0o4000`) when owner UID differs and `S_ISGID` (`0o2000`)
/// when group GID differs, preserving sticky (`0o1000`) and rwx (`0o777`) bits.
#[must_use]
pub fn mask_special_mode_bits(
    mode: u32,
    src_uid: u32,
    src_gid: u32,
    dst_uid: u32,
    dst_gid: u32,
) -> u32 {
    let mut out = mode;
    if src_uid != dst_uid {
        out &= !0o4000;
    }
    if src_gid != dst_gid {
        out &= !0o2000;
    }
    out
}

/// Compute destination permissions from `src_meta` and `dst_meta`, stripping
/// SUID/SGID bits if the effective owner/group of `dst` differs from `src`.
#[must_use]
pub fn effective_permissions(src_meta: &Metadata, dst_meta: &Metadata) -> fs::Permissions {
    let mode = mask_special_mode_bits(
        src_meta.mode(),
        src_meta.uid(),
        src_meta.gid(),
        dst_meta.uid(),
        dst_meta.gid(),
    );
    fs::Permissions::from_mode(mode)
}

/// Copy file permissions. Will also copy
/// [xattr](https://man7.org/linux/man-pages/man7/xattr.7.html)'s if
/// possible.
pub fn copy_permissions(infd: &File, outfd: &File) -> Result<()> {
    let xr = copy_xattr(infd, outfd);
    if let Err(e) = xr {
        // FIXME: We don't have a way of detecting if the
        // target FS supports XAttr, so assume any error is
        // "Unsupported" for now.
        warn!("Failed to copy xattrs from {infd:?}: {e}");
    }

    // FIXME: ACLs, selinux, etc.

    let inmeta = infd.metadata()?;
    let outmeta = outfd.metadata()?;

    debug!("Performing permissions copy");
    outfd.set_permissions(effective_permissions(&inmeta, &outmeta))?;

    Ok(())
}

/// Copy file timestamps.
pub fn copy_timestamps(infd: &File, outfd: &File) -> Result<()> {
    let inmeta = infd.metadata()?;

    debug!("Performing timestamp copy");
    let ftime = FileTimes::new()
        .set_accessed(inmeta.accessed()?)
        .set_modified(inmeta.modified()?);
    outfd.set_times(ftime)?;

    Ok(())
}

/// Timestamp comparison granularity for `--sync` metadata checks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimestampGranularity {
    /// Sub-second (nanosecond) precision (ext4, btrfs, xfs, tmpfs, zfs, etc.).
    Nanosecond,
    /// Whole-second precision (exFAT, HFS/HFS+, ISO9660, SquashFS, ReiserFS, etc.).
    Second,
    /// 2-second precision (FAT12/16/32 / vfat).
    TwoSeconds,
}

impl TimestampGranularity {
    /// Return the coarser of two granularities so comparisons never spuriously
    /// fail when either source or destination uses coarse timestamps.
    #[must_use]
    pub fn coarsest(self, other: Self) -> Self {
        use TimestampGranularity::*;
        match (self, other) {
            (TwoSeconds, _) | (_, TwoSeconds) => TwoSeconds,
            (Second, _) | (_, Second) => Second,
            (Nanosecond, Nanosecond) => Nanosecond,
        }
    }

    /// Compare two `(sec, nsec)` timestamps according to this granularity.
    #[must_use]
    pub fn equal(self, a_sec: i64, a_nsec: i64, b_sec: i64, b_nsec: i64) -> bool {
        match self {
            TimestampGranularity::Nanosecond => a_sec == b_sec && a_nsec == b_nsec,
            TimestampGranularity::Second => a_sec == b_sec,
            TimestampGranularity::TwoSeconds => (a_sec - b_sec).abs() <= 1,
        }
    }
}

/// Find the deepest existing ancestor of `path` (or `path` itself if it exists).
#[cfg(all(target_os = "linux", feature = "use_linux"))]
pub(crate) fn existing_ancestor(path: &Path) -> &Path {
    let mut cur = path;
    while !cur.exists() {
        match cur.parent() {
            Some(p) if !p.as_os_str().is_empty() => cur = p,
            _ => break,
        }
    }
    cur
}

/// Copy file timestamps using path-based `utimensat` with `SYMLINK_NOFOLLOW`.
/// Works on directories without read permission (e.g. `0000`/`0111`), symlinks,
/// and special files.
pub fn copy_timestamps_path(src_meta: &Metadata, dst: &Path) -> Result<()> {
    let times = Timestamps {
        last_access: Timespec {
            tv_sec: src_meta.atime() as _,
            tv_nsec: src_meta.atime_nsec() as _,
        },
        last_modification: Timespec {
            tv_sec: src_meta.mtime() as _,
            tv_nsec: src_meta.mtime_nsec() as _,
        },
    };
    utimensat(CWD, dst, &times, AtFlags::SYMLINK_NOFOLLOW)?;
    Ok(())
}

pub fn copy_owner(infd: &File, outfd: &File) -> Result<()> {
    let inmeta = infd.metadata()?;
    let outmeta = outfd.metadata()?;
    if inmeta.uid() != outmeta.uid() || inmeta.gid() != outmeta.gid() {
        let uid = (inmeta.uid() != outmeta.uid()).then_some(inmeta.uid());
        let gid = (inmeta.gid() != outmeta.gid()).then_some(inmeta.gid());
        fchown(outfd, uid, gid)?;
    }

    Ok(())
}

pub(crate) fn read_bytes(fd: &File, buf: &mut [u8], off: usize) -> Result<usize> {
    Ok(pread(fd, buf, off as u64)?)
}

pub(crate) fn write_bytes(fd: &File, buf: &mut [u8], off: usize) -> Result<usize> {
    Ok(pwrite(fd, buf, off as u64)?)
}

/// Copy a block of bytes at an offset between files. Uses Posix pread/pwrite.
pub(crate) fn copy_range_uspace(reader: &File, writer: &File, nbytes: usize, off: usize) -> Result<usize> {
    // FIXME: For larger buffers we should use a pre-allocated thread-local?
    let mut buf = vec![0; nbytes];

    let mut written: usize = 0;
    while written < nbytes {
        let next = cmp::min(nbytes - written, nbytes);
        let noff = off + written;

        let rlen = match read_bytes(reader, &mut buf[..next], noff) {
            Ok(0) => return Err(Error::InvalidSource("Source file ended prematurely.")),
            Ok(len) => len,
            Err(e) => return Err(e),
        };

        let _wlen = match write_bytes(writer, &mut buf[..rlen], noff) {
            Ok(len) if len < rlen => {
                return Err(Error::InvalidSource("Failed write to file."))
            }
            Ok(len) => len,
            Err(e) => return Err(e),
        };

        written += rlen;
    }
    Ok(written)
}

/// Slightly modified version of io::copy() that only copies a set amount of bytes.
pub(crate) fn copy_bytes_uspace(mut reader: &File, mut writer: &File, nbytes: usize) -> Result<usize> {
    let mut buf = vec![0; nbytes];

    let mut written = 0;
    while written < nbytes {
        let next = cmp::min(nbytes - written, nbytes);
        let len = match reader.read(&mut buf[..next]) {
            Ok(0) => return Err(Error::InvalidSource("Source file ended prematurely.")),
            Ok(len) => len,
            Err(ref e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.into())
        };
        writer.write_all(&buf[..len])?;
        written += len;
    }
    Ok(written)
}

/// Allocate file space on disk. Uses Posix ftruncate().
pub fn allocate_file(fd: &File, len: u64) -> Result<()> {
    Ok(ftruncate(fd, len)?)
}

/// Merge any contiguous extents in a list. See [merge_extents].
pub fn merge_extents(extents: Vec<Extent>) -> Result<Vec<Extent>> {
    let mut merged: Vec<Extent> = vec![];

    let mut prev: Option<Extent> = None;
    for e in extents {
        match prev {
            Some(p) => {
                if e.start == p.end + 1 {
                    // Current & prev are contiguous, merge & see what
                    // comes next.
                    prev = Some(Extent {
                        start: p.start,
                        end: e.end,
                        shared: p.shared & e.shared,
                    });
                } else {
                    merged.push(p);
                    prev = Some(e);
                }
            }
            // First iter
            None => prev = Some(e),
        }
    }
    if let Some(p) = prev {
        merged.push(p);
    }

    Ok(merged)
}


/// Return true if extended attributes differ between `src` and `dst`.
/// Returns `false` if xattrs are unsupported or cannot be listed.
pub fn xattrs_differ(src: &Path, dst: &Path) -> bool {
    if !XATTR_SUPPORTED {
        return false;
    }

    let src_names: HashSet<OsString> = match xattr::list(src) {
        Ok(attrs) => attrs.collect(),
        Err(_) => return false,
    };
    let dst_names: HashSet<OsString> = match xattr::list(dst) {
        Ok(attrs) => attrs.collect(),
        Err(_) => return false,
    };

    if src_names != dst_names {
        return true;
    }

    for name in &src_names {
        let s_val = xattr::get(src, name).ok().flatten();
        let d_val = xattr::get(dst, name).ok().flatten();
        if s_val != d_val {
            return true;
        }
    }

    false
}

/// Synchronise xattrs from `src` to `dst` by path. Copies all xattrs present
/// in `src` to `dst` and removes any xattrs present only in `dst`. Best-effort:
/// individual failures are logged as warnings rather than propagated. Does nothing
/// on platforms where xattrs are not supported.
pub fn sync_xattrs(src: &Path, dst: &Path) -> Result<()> {
    if !XATTR_SUPPORTED {
        return Ok(());
    }

    let src_attrs: HashMap<OsString, Vec<u8>> = match xattr::list(src) {
        Ok(attrs) => {
            let mut map = HashMap::new();
            for name in attrs {
                match xattr::get(src, &name) {
                    Ok(Some(val)) => {
                        map.insert(name, val);
                    }
                    Ok(None) => {}
                    Err(e) => warn!("Failed to get xattr {name:?} from {src:?}: {e}"),
                }
            }
            map
        }
        Err(e) => {
            warn!("Failed to list xattrs for {src:?}: {e}");
            return Ok(());
        }
    };

    let dst_attrs: HashMap<OsString, Vec<u8>> = match xattr::list(dst) {
        Ok(attrs) => {
            let mut map = HashMap::new();
            for name in attrs {
                if let Ok(Some(val)) = xattr::get(dst, &name) {
                    map.insert(name, val);
                }
            }
            map
        }
        Err(e) => {
            warn!("Failed to list xattrs for {dst:?}: {e}");
            return Ok(());
        }
    };

    let mut to_set: Vec<(&OsString, &[u8])> = Vec::new();
    for (name, val) in &src_attrs {
        if dst_attrs.get(name).map(|v| v.as_slice()) != Some(val.as_slice()) {
            to_set.push((name, val.as_slice()));
        }
    }
    let to_remove: Vec<&OsString> = dst_attrs
        .keys()
        .filter(|name| !src_attrs.contains_key(*name))
        .collect();

    if to_set.is_empty() && to_remove.is_empty() {
        return Ok(());
    }

    // Temporarily add owner write bit if dst is a non-symlink without 0o200,
    // because xattr modifications on user.* fail with EACCES on read-only entries.
    let mut added_write = false;
    if let Ok(dst_meta) = dst.symlink_metadata()
        && !dst_meta.file_type().is_symlink()
        && dst_meta.mode() & 0o200 == 0
    {
        let mut perms = dst_meta.permissions();
        perms.set_mode(dst_meta.mode() | 0o200);
        if fs::set_permissions(dst, perms).is_ok() {
            added_write = true;
        }
    }

    for (name, val) in to_set {
        if let Err(e) = xattr::set(dst, name, val) {
            warn!("Failed to set xattr {name:?} on {dst:?}: {e}");
        }
    }

    for name in to_remove {
        if let Err(e) = xattr::remove(dst, name) {
            warn!("Failed to remove xattr {name:?} from {dst:?}: {e}");
        }
    }

    if added_write
        && let Ok(dst_meta) = dst.symlink_metadata()
    {
        let mut perms = dst_meta.permissions();
        perms.set_mode(dst_meta.mode() & !0o200);
        if let Err(e) = fs::set_permissions(dst, perms) {
            warn!("Failed to restore permissions after xattr sync on {dst:?}: {e}");
        }
    }

    Ok(())
}

/// Determine if two files are the same by examining their inodes.
pub fn is_same_file(src: &Path, dest: &Path) -> Result<bool> {
    let sstat = src.metadata()?;
    let dstat = dest.metadata()?;
    let same = (sstat.ino() == dstat.ino())
        && (sstat.dev() == dstat.dev());

    Ok(same)
}

/// Copy a file. This differs from [std::fs::copy] in that it looks
/// for sparse blocks and skips them.
pub fn copy_file(from: &Path, to: &Path) -> Result<u64> {
    let infd = File::open(from)?;
    let len = infd.metadata()?.len();

    let outfd = File::create(to)?;
    allocate_file(&outfd, len)?;

    let total = if probably_sparse(&infd)? {
        copy_sparse(&infd, &outfd)?
    } else {
        copy_file_bytes(&infd, &outfd, len)? as u64
    };

    Ok(total)
}

/// Sync an open file to disk. Uses `fsync(2)`.
pub fn sync(fd: &File) -> Result<()> {
    Ok(fsync(fd)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::read;
    use std::ops::Range;
    use tempfile::tempdir;

    impl From<Range<u64>> for Extent {
        fn from(r: Range<u64>) -> Self {
            Extent {
                start: r.start,
                end: r.end,
                shared: false,
            }
        }
    }

    #[test]
    fn test_copy_bytes_uspace_large() {
        let dir = tempdir().unwrap();
        let from = dir.path().join("from.bin");
        let to = dir.path().join("to.bin");
        let size = 128 * 1024;
        let data = "X".repeat(size);

        {
            let mut fd: File = File::create(&from).unwrap();
            write!(fd, "{data}").unwrap();
        }

        {
            let infd = File::open(&from).unwrap();
            let outfd = File::create(&to).unwrap();
            let written = copy_bytes_uspace(&infd, &outfd, size).unwrap();

            assert_eq!(written, size);
        }

        assert_eq!(from.metadata().unwrap().len(), to.metadata().unwrap().len());

        {
            let from_data = read(&from).unwrap();
            let to_data = read(&to).unwrap();
            assert_eq!(from_data, to_data);
        }
    }

    #[test]
    fn test_copy_range_uspace_large() {
        let dir = tempdir().unwrap();
        let from = dir.path().join("from.bin");
        let to = dir.path().join("to.bin");
        let size = 128 * 1024;
        let data = "X".repeat(size);

        {
            let mut fd: File = File::create(&from).unwrap();
            write!(fd, "{data}").unwrap();
        }

        {
            let infd = File::open(&from).unwrap();
            let outfd = File::create(&to).unwrap();

            let blocksize = size / 4;
            let mut written = 0;

            for off in (0..4).rev() {
                written += copy_range_uspace(&infd, &outfd, blocksize, blocksize * off).unwrap();
            }

            assert_eq!(written, size);
        }

        assert_eq!(from.metadata().unwrap().len(), to.metadata().unwrap().len());

        {
            let from_data = read(&from).unwrap();
            let to_data = read(&to).unwrap();
            assert_eq!(from_data, to_data);
        }
    }

    #[test]
    fn test_extent_merge() -> Result<()> {
        assert_eq!(merge_extents(vec!())?, vec!());
        assert_eq!(merge_extents(
            vec!((0..1).into()))?,
            vec!((0..1).into()));

        assert_eq!(merge_extents(
            vec!((0..1).into(),
                (10..20).into()))?,
            vec!((0..1).into(),
                (10..20).into()));
        assert_eq!(merge_extents(
            vec!((0..10).into(),
                (11..20).into()))?,
            vec!((0..20).into()));
        assert_eq!(
            merge_extents(
                vec!((0..5).into(),
                    (11..20).into(),
                    (21..30).into(),
                    (40..50).into()))?,
            vec!((0..5).into(),
                (11..30).into(),
                (40..50).into())
        );
        assert_eq!(
            merge_extents(vec!((0..5).into(),
                (11..20).into(),
                (21..30).into(),
                (40..50).into(),
                (51..60).into()))?,
            vec!((0..5).into(),
                (11..30).into(),
                (40..60).into())
        );
        assert_eq!(
            merge_extents(
                vec!((0..10).into(),
                    (11..20).into(),
                    (21..30).into(),
                    (31..50).into(),
                    (51..60).into()))?,
            vec!((0..60).into())
        );
        Ok(())
    }


    #[test]
    fn test_copy_file() -> Result<()> {
        let dir = tempdir()?;
        let from = dir.path().join("file.bin");
        let len = 32 * 1024 * 1024;

        {
            let mut fd = File::create(&from)?;
            let data = "X".repeat(len);
            write!(fd, "{data}").unwrap();
        }

        assert_eq!(len, from.metadata()?.len() as usize);

        let to = dir.path().join("sparse.copy.bin");
        crate::copy_file(&from, &to)?;

        assert_eq!(len, to.metadata()?.len() as usize);

        Ok(())
    }

    #[test]
    fn test_mask_special_mode_bits() {
        // Same uid & gid: preserve SUID, SGID, and sticky bits.
        assert_eq!(mask_special_mode_bits(0o7755, 1000, 1000, 1000, 1000), 0o7755);
        // Different uid: strip SUID (0o4000), keep SGID and sticky.
        assert_eq!(mask_special_mode_bits(0o7755, 1000, 1000, 0, 1000), 0o3755);
        // Different gid: strip SGID (0o2000), keep SUID and sticky.
        assert_eq!(mask_special_mode_bits(0o7755, 1000, 1000, 1000, 0), 0o5755);
        // Both uid & gid differ: strip SUID and SGID, keep sticky (0o1000).
        assert_eq!(mask_special_mode_bits(0o7755, 1000, 1000, 0, 0), 0o1755);
    }

    #[test]
    fn test_timestamp_granularity() {
        use TimestampGranularity::*;
        assert_eq!(Nanosecond.coarsest(Nanosecond), Nanosecond);
        assert_eq!(Nanosecond.coarsest(Second), Second);
        assert_eq!(Second.coarsest(Nanosecond), Second);
        assert_eq!(Second.coarsest(TwoSeconds), TwoSeconds);
        assert_eq!(TwoSeconds.coarsest(Nanosecond), TwoSeconds);

        assert!(Nanosecond.equal(100, 500, 100, 500));
        assert!(!Nanosecond.equal(100, 500, 100, 501));

        assert!(Second.equal(100, 500, 100, 0));
        assert!(!Second.equal(100, 0, 101, 0));

        assert!(TwoSeconds.equal(100, 999, 101, 0));
        assert!(TwoSeconds.equal(101, 0, 100, 999));
        assert!(!TwoSeconds.equal(100, 0, 102, 0));
    }
}
