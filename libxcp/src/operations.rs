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

use std::collections::{HashMap, HashSet};
use std::io::{ErrorKind, Read};
use std::os::unix::fs::{chown, lchown, symlink, MetadataExt, PermissionsExt};
use std::{cmp, thread};
use std::fs::{self, canonicalize, create_dir_all, read_link, File, Metadata};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crossbeam_channel as cbc;
use libfs::{
    allocate_file, copy_file_bytes, copy_node, copy_owner, copy_permissions,
    copy_timestamps, copy_timestamps_path, effective_permissions, mask_special_mode_bits,
    next_sparse_segments, probably_sparse, reflink, sync, sync_xattrs, xattrs_differ, FileType,
};
use log::{debug, error, info, warn};
use walkdir::WalkDir;

use crate::backup::{get_backup_path, needs_backup};
use crate::config::{Config, Reflink};
use crate::errors::{Result, XcpError};
use crate::feedback::{StatusUpdate, StatusUpdater};
use crate::paths::{parse_ignore, ignore_filter};

#[derive(Debug)]
pub struct CopyHandle {
    pub infd: File,
    pub outfd: File,
    pub metadata: Metadata,
    pub config: Arc<Config>,
    finalised: bool,
}

impl CopyHandle {
    pub fn new(from: &Path, to: &Path, config: &Arc<Config>) -> Result<CopyHandle> {
        let infd = File::open(from)?;
        let metadata = infd.metadata()?;

        if needs_backup(to, config)? {
            let backup = get_backup_path(to)?;
            info!("Backup: Rename {to:?} to {backup:?}");
            fs::rename(to, backup)?;
        } else if config.sync && to.symlink_metadata().is_ok() {
            // Unlink before recreating so read-only targets, stale xattrs/ACLs,
            // and unrelated hardlinks in dst are never mutated in-place.
            fs::remove_file(to)?;
        }

        let outfd = File::create(to)?;
        allocate_file(&outfd, metadata.len())?;

        let handle = CopyHandle {
            infd,
            outfd,
            metadata,
            config: config.clone(),
            finalised: false,
        };

        Ok(handle)
    }

    /// Copy len bytes from wherever the descriptor cursors are set.
    fn copy_bytes(&self, len: u64, updates: &Arc<dyn StatusUpdater>) -> Result<u64> {
        let mut written = 0;
        while written < len {
            let bytes_to_copy = cmp::min(len - written, self.config.block_size);
            let bytes = copy_file_bytes(&self.infd, &self.outfd, bytes_to_copy)? as u64;
            written += bytes;
            updates.send(StatusUpdate::Copied(bytes))?;
        }

        Ok(written)
    }

    /// Wrapper around copy_bytes that looks for sparse blocks and skips them.
    fn copy_sparse(&self, updates: &Arc<dyn StatusUpdater>) -> Result<u64> {
        let len = self.metadata.len();
        let mut pos = 0;

        while pos < len {
            let (next_data, next_hole) = next_sparse_segments(&self.infd, &self.outfd, pos)?;

            let _written = self.copy_bytes(next_hole - next_data, updates)?;
            pos = next_hole;
        }

        Ok(len)
    }

    pub fn try_reflink(&self) -> Result<bool> {
        match self.config.reflink {
            Reflink::Always | Reflink::Auto => {
                debug!("Attempting reflink from {:?}->{:?}", self.infd, self.outfd);
                let worked = reflink(&self.infd, &self.outfd)?;
                if worked {
                    debug!("Reflink {:?} succeeded", self.outfd);
                    Ok(true)
                } else if self.config.reflink == Reflink::Always {
                    Err(XcpError::ReflinkFailed(format!("{:?}->{:?}", self.infd, self.outfd)).into())
                } else {
                    debug!("Failed to reflink, falling back to copy");
                    Ok(false)
                }
            }

            Reflink::Never => {
                Ok(false)
            }
        }
    }

    pub fn copy_file(&self, updates: &Arc<dyn StatusUpdater>) -> Result<u64> {
        if self.try_reflink()? {
            return Ok(self.metadata.len());
        }
        let total = if probably_sparse(&self.infd)? {
            self.copy_sparse(updates)?
        } else {
            self.copy_bytes(self.metadata.len(), updates)?
        };

        Ok(total)
    }

    /// Finalise metadata and fsync explicitly so callers can propagate errors.
    pub fn finalise(&mut self) -> Result<()> {
        self.finalised = true;
        self.finalise_copy()
    }

    fn finalise_copy(&self) -> Result<()> {
        // Apply ownership before permissions: on POSIX/Linux, fchown() clears
        // SUID/SGID bits and security.capability xattrs.
        if self.config.ownership && copy_owner(&self.infd, &self.outfd).is_err() {
            warn!("Failed to copy file ownership: {:?}", self.infd);
        }
        if !self.config.no_perms {
            copy_permissions(&self.infd, &self.outfd)?;
        }
        if !self.config.no_timestamps {
            copy_timestamps(&self.infd, &self.outfd)?;
        }
        if self.config.fsync {
            debug!("Syncing file {:?}", self.outfd);
            sync(&self.outfd)?;
        }
        Ok(())
    }
}

impl Drop for CopyHandle {
    fn drop(&mut self) {
        if !self.finalised
            && let Err(e) = self.finalise_copy()
        {
            error!("Error during finalising copy operation {:?} -> {:?}: {}", self.infd, self.outfd, e);
        }
    }
}

#[derive(Debug)]
pub enum Operation {
    Copy(PathBuf, PathBuf),
    Link(PathBuf, PathBuf),
    Special(PathBuf, PathBuf),
}

pub fn tree_walker(
    sources: Vec<PathBuf>,
    dest: &Path,
    config: &Config,
    work_tx: cbc::Sender<Operation>,
    stats: Arc<dyn StatusUpdater>,
) -> Result<()> {
    debug!("Starting walk worker {:?}", thread::current().id());

    for source in sources {
        let sourcedir = source
            .components()
            .next_back()
            .ok_or(XcpError::InvalidSource("Failed to find source directory name."))?;

        let target_base = if dest.exists() && dest.is_dir() && !config.no_target_directory {
            dest.join(sourcedir)
        } else {
            dest.to_path_buf()
        };
        debug!("Target base is {target_base:?}");

        let gitignore = parse_ignore(&source, config)?;

        for entry in WalkDir::new(&source).follow_root_links(false)
            .into_iter()
            .filter_entry(|e| ignore_filter(e, &gitignore))
        {
            debug!("Got tree entry {entry:?}");
            let epath = entry?.into_path();
            let from = if config.dereference {
                let cpath = canonicalize(&epath)?;
                debug!("Dereferencing {epath:?} into {cpath:?}");
                cpath
            } else {
                epath.clone()
            };
            let meta = from.symlink_metadata()?;
            let path = epath.strip_prefix(&source)?;
            let target = if !empty_path(path) {
                target_base.join(path)
            } else {
                target_base.clone()
            };

            if config.no_clobber && target.exists() {
                let msg = "Destination file exists and --no-clobber is set.";
                stats.send(StatusUpdate::Error(
                    XcpError::DestinationExists(msg, target)))?;
                return Err(XcpError::EarlyShutdown(msg).into());
            }

            let ft = FileType::from(meta.file_type());
            match ft {
                FileType::File => {
                    debug!("Send copy operation {from:?} to {target:?}");
                    stats.send(StatusUpdate::Size(meta.len()))?;
                    work_tx.send(Operation::Copy(from, target))?;
                }

                FileType::Symlink => {
                    let lfile = read_link(from)?;
                    debug!("Send symlink operation {lfile:?} to {target:?}");
                    work_tx.send(Operation::Link(lfile, target))?;
                }

                FileType::Dir => {
                    // Create dir tree immediately as we can't
                    // guarantee a worker will action the creation
                    // before a subsequent copy operation requires it.
                    debug!("Creating target directory {target:?}");
                    if let Err(err) = create_dir_all(&target) {
                        let msg = format!("Error creating target directory: {err}");
                        error!("{msg}");
                        return Err(XcpError::CopyError(msg).into())
                    }
                    if config.ownership &&
                        let Err(e) = chown(&target, Some(meta.uid()), Some(meta.gid()))
                    {
                        warn!("Failed to copy directory ownership: {target:?}: {e}");
                    }
                }

                FileType::Socket | FileType::Char | FileType::Fifo => {
                    debug!("Special file found: {from:?} to {target:?}");
                    work_tx.send(Operation::Special(from, target))?;
                }

                FileType::Block => {
                    if config.copy_special {
                        debug!("Block device found: {from:?} to {target:?}");
                        work_tx.send(Operation::Special(from, target))?;
                    } else {
                        error!("Block device found but --special not set: {target:?}");
                        return Err(XcpError::UnknownFileType(target).into());
                    }
                }

                FileType::Other => {
                    error!("Unsupported filetype found: {target:?} -> {ft:?}");
                    return Err(XcpError::UnknownFileType(target).into());
                }
            };
        }
    }
    debug!("Walk-worker finished: {:?}", thread::current().id());

    Ok(())
}

fn empty_path(path: &Path) -> bool {
    *path == PathBuf::new()
}

/// Ensure `dir` (and recursively any subdirectories) has owner `rwx` (`0o700`)
/// so `remove_dir_all` can delete read-only directory trees.
fn make_dirs_writable(dir: &Path) {
    if let Ok(meta) = dir.symlink_metadata()
        && meta.file_type().is_dir()
    {
        if meta.mode() & 0o700 != 0o700 {
            let mut perms = meta.permissions();
            perms.set_mode(meta.mode() | 0o700);
            let _ = fs::set_permissions(dir, perms);
        }
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.symlink_metadata()
                    .map(|m| m.file_type().is_dir())
                    .unwrap_or(false)
                {
                    make_dirs_writable(&p);
                }
            }
        }
    }
}

/// Remove a directory tree even if some directories inside it lack write
/// permissions (e.g. `0555`).
pub fn remove_dir_all_writable(path: &Path) -> Result<()> {
    match fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == ErrorKind::PermissionDenied => {
            make_dirs_writable(path);
            fs::remove_dir_all(path)?;
            Ok(())
        }
        Err(e) => Err(e.into()),
    }
}

/// Ensure a destination directory has owner `rwx` (`0o700`) during the sync
/// walk so copy workers and deletion can modify entries inside it. Final
/// permissions are applied bottom-up by `sync_dir_metadata()`.
fn ensure_dir_writable(dir: &Path) -> Result<()> {
    if let Ok(meta) = dir.symlink_metadata()
        && meta.file_type().is_dir()
        && meta.mode() & 0o700 != 0o700
    {
        let mut perms = meta.permissions();
        perms.set_mode(meta.mode() | 0o700);
        fs::set_permissions(dir, perms)?;
    }
    Ok(())
}

/// Copy a special file (FIFO, socket, char/block device) and apply its metadata.
pub fn copy_special_file(from: &Path, to: &Path, config: &Config) -> Result<()> {
    if let Ok(m) = to.symlink_metadata() {
        if config.no_clobber {
            return Err(XcpError::DestinationExists(
                "Destination file exists and --no-clobber is set.",
                to.to_path_buf(),
            )
            .into());
        }
        if m.file_type().is_dir() {
            remove_dir_all_writable(to)?;
        } else {
            fs::remove_file(to)?;
        }
    }
    copy_node(from, to)?;
    if let Ok(src_meta) = from.symlink_metadata() {
        if config.ownership
            && let Err(e) = lchown(to, Some(src_meta.uid()), Some(src_meta.gid()))
        {
            warn!("Failed to copy ownership for special file {to:?}: {e}");
        }
        if config.copy_xattrs
            && let Err(e) = sync_xattrs(from, to)
        {
            warn!("Failed to sync xattrs for special file {to:?}: {e}");
        }
        if !config.no_perms {
            let dst_meta = to.symlink_metadata()?;
            fs::set_permissions(to, effective_permissions(&src_meta, &dst_meta))?;
        }
        if !config.no_timestamps {
            copy_timestamps_path(&src_meta, to)?;
        }
    }
    Ok(())
}

fn compute_blake3(path: &Path) -> Result<[u8; 32]> {
    let mut file = File::open(path)?;
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0u8; 1 << 20]; // 1 MiB
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(*hasher.finalize().as_bytes())
}

/// Compare a batch of `(src, dst, src_meta, dst_meta)` file pairs by BLAKE3
/// hash in parallel, queuing `Operation::Copy` for pairs whose content differs
/// and synchronising metadata in-place when content matches.
fn parallel_checksum(
    candidates: Vec<(PathBuf, PathBuf, Metadata, Metadata)>,
    config: &Arc<Config>,
    work_tx: &cbc::Sender<Operation>,
    stats: &Arc<dyn StatusUpdater>,
) -> Result<()> {
    let nworkers = config.num_checksum_workers();
    let (tx, rx) = cbc::unbounded::<(PathBuf, PathBuf, Metadata, Metadata)>();

    let handles: Vec<_> = (0..nworkers)
        .map(|_| {
            let wrx = rx.clone();
            let wtx = work_tx.clone();
            let wstats = stats.clone();
            let wconfig = config.clone();
            thread::spawn(move || -> Result<()> {
                for (src, dst, src_meta, dst_meta) in wrx {
                    let src_hash = compute_blake3(&src)?;
                    let dst_hash = compute_blake3(&dst)?;
                    if src_hash != dst_hash {
                        debug!("Sync: checksum differs, queuing copy {:?}", src);
                        if wconfig.dry_run {
                            wstats.send(StatusUpdate::Notice(format!(
                                "would copy (checksum differs): {} -> {}",
                                src.display(),
                                dst.display()
                            )))?;
                        } else {
                            wstats.send(StatusUpdate::Size(src_meta.len()))?;
                            wtx.send(Operation::Copy(src, dst))?;
                        }
                    } else {
                        debug!("Sync: skip unchanged (checksum match) {:?}", src);
                        sync_entry_metadata(
                            &src, &dst, &src_meta, &dst_meta, false, &wconfig, &wstats,
                        )?;
                    }
                }
                Ok(())
            })
        })
        .collect();

    for item in candidates {
        tx.send(item)
            .map_err(|_| XcpError::CopyError("Checksum worker disconnected".to_string()))?;
    }
    drop(tx);

    for handle in handles {
        handle
            .join()
            .map_err(|_| XcpError::CopyError("Error in parallel checksum".to_string()))??;
    }

    Ok(())
}

/// Return true when a source file's content must be re-copied over an existing
/// destination file. Compares size and (unless `--no-timestamps` is set) mtime
/// at nanosecond precision. Metadata-only differences (permissions, atime,
/// ownership, xattrs) do not trigger a data re-copy.
fn needs_content_copy(src: &Metadata, dst: &Metadata, config: &Config) -> bool {
    if src.len() != dst.len() {
        return true;
    }
    if !config.no_timestamps
        && (src.mtime() != dst.mtime() || src.mtime_nsec() != dst.mtime_nsec())
    {
        return true;
    }
    false
}

/// Expected destination mode bits given `src_meta`, `dst_meta`, and `ownership`.
fn expected_dest_mode(src_meta: &Metadata, dst_meta: &Metadata, ownership: bool) -> u32 {
    let expected_uid = if ownership {
        src_meta.uid()
    } else {
        dst_meta.uid()
    };
    let expected_gid = if ownership {
        src_meta.gid()
    } else {
        dst_meta.gid()
    };
    mask_special_mode_bits(
        src_meta.mode(),
        src_meta.uid(),
        src_meta.gid(),
        expected_uid,
        expected_gid,
    )
}

/// Synchronise metadata (ownership, xattrs, permissions, timestamps) in-place
/// for an entry whose content/type already matches. Applies changes in strict
/// POSIX order: `lchown` -> `sync_xattrs` -> `set_permissions` -> `utimensat`.
fn sync_entry_metadata(
    from: &Path,
    target: &Path,
    src_meta: &Metadata,
    dst_meta: &Metadata,
    is_symlink: bool,
    config: &Config,
    stats: &Arc<dyn StatusUpdater>,
) -> Result<()> {
    let need_owner = config.ownership
        && (src_meta.uid() != dst_meta.uid() || src_meta.gid() != dst_meta.gid());
    let need_xattrs = !is_symlink && config.copy_xattrs && xattrs_differ(from, target);
    let expected_mode = expected_dest_mode(src_meta, dst_meta, config.ownership);
    // Re-apply permissions whenever ownership or xattrs change: on Linux,
    // lchown(2) clears SUID/SGID bits and POSIX ACL xattr updates can modify
    // group permission bits in st_mode.
    let need_perms = !is_symlink
        && !config.no_perms
        && ((expected_mode & 0o7777) != (dst_meta.mode() & 0o7777)
            || need_owner
            || need_xattrs);
    let need_times = !config.no_timestamps
        && (src_meta.mtime() != dst_meta.mtime()
            || src_meta.mtime_nsec() != dst_meta.mtime_nsec()
            || src_meta.atime() != dst_meta.atime()
            || src_meta.atime_nsec() != dst_meta.atime_nsec());

    if !need_owner && !need_xattrs && !need_perms && !need_times {
        return Ok(());
    }

    if config.dry_run {
        stats.send(StatusUpdate::Notice(format!(
            "would update metadata: {}",
            target.display()
        )))?;
        return Ok(());
    }

    if need_owner
        && let Err(e) = lchown(target, Some(src_meta.uid()), Some(src_meta.gid()))
    {
        warn!("Failed to sync ownership for {target:?}: {e}");
    }
    if need_xattrs
        && let Err(e) = sync_xattrs(from, target)
    {
        warn!("Failed to sync xattrs for {from:?}: {e}");
    }
    if need_perms {
        // Re-read metadata so effective_permissions sees the actual post-lchown owner.
        let cur_meta = target.symlink_metadata()?;
        fs::set_permissions(target, effective_permissions(src_meta, &cur_meta))?;
    }
    if need_times {
        copy_timestamps_path(src_meta, target)?;
    }

    Ok(())
}

/// Check whether two special files have the same type and (for devices) device ID.
fn special_matches(src_meta: &Metadata, dst_meta: &Metadata) -> bool {
    let src_ft = FileType::from(src_meta.file_type());
    let dst_ft = FileType::from(dst_meta.file_type());
    match (src_ft, dst_ft) {
        (FileType::Socket, FileType::Socket) | (FileType::Fifo, FileType::Fifo) => true,
        (FileType::Char, FileType::Char) | (FileType::Block, FileType::Block) => {
            src_meta.rdev() == dst_meta.rdev()
        }
        _ => false,
    }
}

/// Walk `source`, emitting copy/special operations for entries that are new or
/// changed relative to `dest`, and updating metadata in-place for unchanged
/// entries. Returns the set of relative paths present in `source` so stale
/// destination entries can be removed after all copy workers finish.
pub fn sync_walker(
    source: &Path,
    dest: &Path,
    config: &Arc<Config>,
    work_tx: cbc::Sender<Operation>,
    stats: Arc<dyn StatusUpdater>,
) -> Result<HashSet<PathBuf>> {
    debug!("Starting sync walk worker {:?}", thread::current().id());

    if !config.dry_run && !dest.exists() {
        create_dir_all(dest)?;
    }

    let mut source_relpaths: HashSet<PathBuf> = HashSet::new();
    // Maps (dev, ino) of hard-linked source files to (first_dest_path, was_copied).
    let mut hardlink_map: HashMap<(u64, u64), (PathBuf, bool)> = HashMap::new();
    // Files whose metadata matches but content must be verified with BLAKE3.
    let mut checksum_candidates: Vec<(PathBuf, PathBuf, Metadata, Metadata)> = Vec::new();
    let gitignore = parse_ignore(source, config)?;

    for entry in WalkDir::new(source)
        .follow_root_links(config.dereference)
        .follow_links(config.dereference)
        .into_iter()
        .filter_entry(|e| ignore_filter(e, &gitignore))
    {
        let epath = entry?.into_path();
        let from = if config.dereference {
            let cpath = canonicalize(&epath)?;
            debug!("Dereferencing {epath:?} into {cpath:?}");
            cpath
        } else {
            epath.clone()
        };

        let meta = if config.dereference {
            from.metadata()?
        } else {
            from.symlink_metadata()?
        };
        let rel = epath.strip_prefix(source)?;
        let target = if !empty_path(rel) {
            dest.join(rel)
        } else {
            dest.to_path_buf()
        };

        let ft = FileType::from(meta.file_type());
        match ft {
            FileType::Dir => {
                source_relpaths.insert(rel.to_path_buf());
                match target.symlink_metadata() {
                    Ok(m) if !m.file_type().is_dir() => {
                        if config.dry_run {
                            stats.send(StatusUpdate::Notice(format!(
                                "would replace with dir: {}",
                                target.display()
                            )))?;
                        } else {
                            debug!("Sync: removing non-directory blocking {target:?}");
                            fs::remove_file(&target)?;
                            create_dir_all(&target)?;
                        }
                    }
                    Err(_) => {
                        if config.dry_run {
                            stats.send(StatusUpdate::Notice(format!(
                                "would create dir: {}",
                                target.display()
                            )))?;
                        } else {
                            debug!("Sync: creating directory {target:?}");
                            if let Err(err) = create_dir_all(&target) {
                                let msg = format!("Error creating target directory: {err}");
                                error!("{msg}");
                                return Err(XcpError::CopyError(msg).into());
                            }
                        }
                    }
                    Ok(dst_meta) => {
                        if config.dry_run {
                            sync_entry_metadata(
                                &from, &target, &meta, &dst_meta, false, config, &stats,
                            )?;
                        }
                    }
                }
                if !config.dry_run {
                    // Keep target writable while workers/deletion run inside it;
                    // sync_dir_metadata() applies final owner/xattrs/perms/times.
                    ensure_dir_writable(&target)?;
                }
            }

            FileType::File => {
                source_relpaths.insert(rel.to_path_buf());
                if config.preserve_hardlinks && meta.nlink() > 1 {
                    let key = (meta.dev(), meta.ino());
                    if let Some((first_dest, first_copied)) = hardlink_map.get(&key).cloned() {
                        let needs_relink = if first_copied && config.dry_run {
                            true
                        } else {
                            match target.symlink_metadata() {
                                Err(_) => true,
                                Ok(dst_meta) if !dst_meta.file_type().is_file() => true,
                                Ok(dst_meta) => match first_dest.symlink_metadata() {
                                    Ok(fd_meta) => {
                                        dst_meta.ino() != fd_meta.ino()
                                            || dst_meta.dev() != fd_meta.dev()
                                    }
                                    Err(_) => true,
                                },
                            }
                        };
                        if needs_relink {
                            if config.dry_run {
                                stats.send(StatusUpdate::Notice(format!(
                                    "would hard link: {} -> {}",
                                    target.display(),
                                    first_dest.display()
                                )))?;
                            } else {
                                if let Ok(m) = target.symlink_metadata() {
                                    if m.file_type().is_dir() {
                                        remove_dir_all_writable(&target)?;
                                    } else {
                                        fs::remove_file(&target)?;
                                    }
                                }
                                debug!("Sync: hard-link {first_dest:?} -> {target:?}");
                                fs::hard_link(&first_dest, &target)?;
                            }
                        } else {
                            debug!("Sync: skip unchanged hard-link {from:?}");
                        }
                    } else {
                        let (is_conflict, should_copy, existing_meta) =
                            match target.symlink_metadata() {
                                Err(_) => (false, true, None),
                                Ok(dst_meta) if !dst_meta.file_type().is_file() => {
                                    (true, true, Some(dst_meta))
                                }
                                Ok(dst_meta) => {
                                    let copy = needs_content_copy(&meta, &dst_meta, config);
                                    (false, copy, Some(dst_meta))
                                }
                            };
                        // When checksum is enabled and metadata matches, verify content inline.
                        let should_copy = should_copy
                            || (config.checksum && {
                                match compute_blake3(&from).and_then(|sh| {
                                    compute_blake3(&target).map(|dh| sh != dh)
                                }) {
                                    Ok(differs) => differs,
                                    Err(e) => {
                                        warn!("Checksum error for {from:?}: {e}");
                                        false
                                    }
                                }
                            });
                        if should_copy {
                            if config.dry_run {
                                stats.send(StatusUpdate::Notice(format!(
                                    "would copy: {} -> {}",
                                    from.display(),
                                    target.display()
                                )))?;
                            } else {
                                if is_conflict
                                    && let Some(dst_meta) = existing_meta
                                {
                                    if dst_meta.file_type().is_dir() {
                                        remove_dir_all_writable(&target)?;
                                    } else {
                                        fs::remove_file(&target)?;
                                    }
                                }
                                debug!("Sync: copy (hard-link first) {from:?} -> {target:?}");
                                stats.send(StatusUpdate::Size(meta.len()))?;
                                let mut hdl = CopyHandle::new(&from, &target, config)?;
                                hdl.copy_file(&stats)?;
                                hdl.finalise()?;
                            }
                            // Insert after copy succeeds (or dry-run notice is emitted)
                            // so subsequent links never point to a missing target.
                            hardlink_map.insert(key, (target.clone(), true));
                        } else if let Some(dst_meta) = existing_meta {
                            sync_entry_metadata(
                                &from, &target, &meta, &dst_meta, false, config, &stats,
                            )?;
                            hardlink_map.insert(key, (target.clone(), false));
                        }
                    }
                } else {
                    let (is_conflict, should_copy, existing_meta) =
                        match target.symlink_metadata() {
                            Err(_) => (false, true, None),
                            Ok(dst_meta) if !dst_meta.file_type().is_file() => {
                                (true, true, Some(dst_meta))
                            }
                            Ok(dst_meta) => {
                                let copy = needs_content_copy(&meta, &dst_meta, config);
                                (false, copy, Some(dst_meta))
                            }
                        };
                    if should_copy {
                        if config.dry_run {
                            stats.send(StatusUpdate::Notice(format!(
                                "would copy: {} -> {}",
                                from.display(),
                                target.display()
                            )))?;
                        } else {
                            if is_conflict
                                && let Some(dst_meta) = existing_meta
                            {
                                if dst_meta.file_type().is_dir() {
                                    remove_dir_all_writable(&target)?;
                                } else {
                                    fs::remove_file(&target)?;
                                }
                            }
                            debug!("Sync: copy {from:?} -> {target:?}");
                            stats.send(StatusUpdate::Size(meta.len()))?;
                            work_tx.send(Operation::Copy(from, target))?;
                        }
                    } else if let Some(dst_meta) = existing_meta {
                        if config.checksum {
                            // Defer content comparison to the parallel checksum phase.
                            debug!("Sync: defer checksum check {from:?}");
                            checksum_candidates.push((from, target, meta, dst_meta));
                        } else {
                            sync_entry_metadata(
                                &from, &target, &meta, &dst_meta, false, config, &stats,
                            )?;
                        }
                    }
                }
            }

            FileType::Symlink => {
                source_relpaths.insert(rel.to_path_buf());
                let link_target = read_link(&from)?;
                let (should_link, existing_meta) = match target.symlink_metadata() {
                    Err(_) => (true, None),
                    Ok(dst_meta) if !dst_meta.file_type().is_symlink() => (true, Some(dst_meta)),
                    Ok(dst_meta) => {
                        let same = read_link(&target)? == link_target;
                        (!same, Some(dst_meta))
                    }
                };
                if should_link {
                    if config.dry_run {
                        stats.send(StatusUpdate::Notice(format!(
                            "would create symlink: {} -> {}",
                            target.display(),
                            link_target.display()
                        )))?;
                    } else {
                        if let Some(dst_meta) = existing_meta {
                            if dst_meta.file_type().is_dir() {
                                remove_dir_all_writable(&target)?;
                            } else {
                                fs::remove_file(&target)?;
                            }
                        }
                        debug!("Sync: symlink {link_target:?} -> {target:?}");
                        symlink(&link_target, &target)?;
                        if config.ownership
                            && let Err(e) = lchown(&target, Some(meta.uid()), Some(meta.gid()))
                        {
                            warn!("Failed to copy symlink ownership {target:?}: {e}");
                        }
                        if !config.no_timestamps
                            && let Err(e) = copy_timestamps_path(&meta, &target)
                        {
                            warn!("Failed to copy symlink timestamps {target:?}: {e}");
                        }
                    }
                } else if let Some(dst_meta) = existing_meta {
                    sync_entry_metadata(
                        &from, &target, &meta, &dst_meta, true, config, &stats,
                    )?;
                }
            }

            FileType::Socket | FileType::Char | FileType::Fifo | FileType::Block => {
                if config.copy_special {
                    source_relpaths.insert(rel.to_path_buf());
                    match target.symlink_metadata() {
                        Ok(dst_meta) if special_matches(&meta, &dst_meta) => {
                            sync_entry_metadata(
                                &from, &target, &meta, &dst_meta, false, config, &stats,
                            )?;
                        }
                        _ => {
                            if config.dry_run {
                                stats.send(StatusUpdate::Notice(format!(
                                    "would copy special: {} -> {}",
                                    from.display(),
                                    target.display()
                                )))?;
                            } else {
                                debug!("Sync: special file {from:?} -> {target:?}");
                                work_tx.send(Operation::Special(from, target))?;
                            }
                        }
                    }
                } else {
                    debug!("Sync: skip special file {from:?}");
                }
            }

            FileType::Other => {
                error!("Unsupported filetype found: {target:?} -> {ft:?}");
                return Err(XcpError::UnknownFileType(target).into());
            }
        }
    }

    if !checksum_candidates.is_empty() {
        debug!("Sync: running parallel checksum on {} candidates", checksum_candidates.len());
        parallel_checksum(checksum_candidates, config, &work_tx, &stats)?;
    }
    debug!("Sync walk-worker finished: {:?}", thread::current().id());
    Ok(source_relpaths)
}

/// Delete destination entries absent from `source_relpaths`. Must run after
/// copy workers have finished so backup/copy operations do not race with scans.
/// Identifies subtree roots — paths whose parent is not also being deleted —
/// and removes each root in parallel across `config.num_workers()` threads.
///
/// Because `source_relpaths` is populated during `sync_walker` after applying
/// `--gitignore` filtering, source entries excluded by `.gitignore` are absent
/// from `source_relpaths` and any matching destination entries are deleted as
/// well (matching `rsync --delete-excluded` semantics).
pub fn delete_stale(
    dest: &Path,
    source_relpaths: &HashSet<PathBuf>,
    config: &Config,
    stats: &Arc<dyn StatusUpdater>,
) -> Result<()> {
    let is_dir = dest
        .symlink_metadata()
        .map(|m| m.file_type().is_dir())
        .unwrap_or(false);
    if !is_dir {
        return Ok(());
    }

    let all_to_delete: Vec<PathBuf> = WalkDir::new(dest)
        .follow_root_links(false)
        .into_iter()
        .filter_map(|e| e.ok())
        .filter(|e| {
            let rel = match e.path().strip_prefix(dest) {
                Ok(r) => r,
                Err(_) => return false,
            };
            !empty_path(rel) && !source_relpaths.contains(rel)
        })
        .map(|e| e.into_path())
        .collect();

    if all_to_delete.is_empty() {
        return Ok(());
    }

    let delete_set: HashSet<&Path> = all_to_delete.iter().map(PathBuf::as_path).collect();
    let roots: Vec<PathBuf> = all_to_delete
        .iter()
        .filter(|p| {
            p.parent()
                .map(|parent| !delete_set.contains(parent))
                .unwrap_or(true)
        })
        .cloned()
        .collect();

    if config.dry_run {
        for path in &roots {
            stats.send(StatusUpdate::Notice(format!(
                "would delete: {}",
                path.display()
            )))?;
        }
    } else {
        parallel_delete(roots, config.num_workers())?;
    }

    Ok(())
}

/// Delete `roots` in parallel across `nworkers` threads. Each root is removed
/// with `remove_dir_all_writable` (directories) or `remove_file`
/// (files/symlinks), so callers must pass only subtree roots.
fn parallel_delete(roots: Vec<PathBuf>, nworkers: usize) -> Result<()> {
    let (tx, rx) = cbc::unbounded::<PathBuf>();

    let handles: Vec<_> = (0..nworkers)
        .map(|_| {
            let wrx = rx.clone();
            thread::spawn(move || -> Result<()> {
                for path in wrx {
                    debug!("Sync: delete {path:?}");
                    match path.symlink_metadata() {
                        Err(_) => {} // already gone
                        Ok(m) if m.file_type().is_dir() => remove_dir_all_writable(&path)?,
                        Ok(_) => fs::remove_file(&path)?,
                    }
                }
                Ok(())
            })
        })
        .collect();

    for path in roots {
        tx.send(path)
            .map_err(|_| XcpError::CopyError("Delete worker disconnected".to_string()))?;
    }
    drop(tx);

    for handle in handles {
        handle
            .join()
            .map_err(|_| XcpError::CopyError("Error in parallel delete".to_string()))??;
    }

    Ok(())
}

/// Apply directory metadata (ownership, xattrs, permissions, timestamps) to all
/// destination directories after copy workers and stale deletion have finished.
/// Walks in `contents_first` order so innermost directories are finalised
/// before their parents, ensuring read-only permissions do not block child
/// operations and parent accesses do not disturb child timestamps.
pub fn sync_dir_metadata(source: &Path, dest: &Path, config: &Config) -> Result<()> {
    if config.no_timestamps && config.no_perms && !config.ownership && !config.copy_xattrs {
        return Ok(());
    }

    let gitignore = parse_ignore(source, config)?;

    for entry in WalkDir::new(source)
        .follow_root_links(config.dereference)
        .follow_links(config.dereference)
        .contents_first(true)
        .into_iter()
        .filter_entry(|e| ignore_filter(e, &gitignore))
    {
        let epath = match entry {
            Ok(e) => e.into_path(),
            Err(e) => {
                warn!("Error walking source for dir metadata sync: {e}");
                continue;
            }
        };

        let meta = if config.dereference {
            match epath.metadata() {
                Ok(m) => m,
                Err(_) => continue,
            }
        } else {
            match epath.symlink_metadata() {
                Ok(m) => m,
                Err(_) => continue,
            }
        };
        if !meta.file_type().is_dir() {
            continue;
        }

        let rel = match epath.strip_prefix(source) {
            Ok(r) => r,
            Err(_) => continue,
        };
        let target = if empty_path(rel) {
            dest.to_path_buf()
        } else {
            dest.join(rel)
        };

        let dst_meta = match target.symlink_metadata() {
            Ok(m) if m.file_type().is_dir() => m,
            _ => continue,
        };

        let need_owner = config.ownership
            && (meta.uid() != dst_meta.uid() || meta.gid() != dst_meta.gid());
        let need_xattrs = config.copy_xattrs && xattrs_differ(&epath, &target);
        let expected_mode = expected_dest_mode(&meta, &dst_meta, config.ownership);
        let need_perms = !config.no_perms
            && ((expected_mode & 0o7777) != (dst_meta.mode() & 0o7777)
                || need_owner
                || need_xattrs);
        let need_times = !config.no_timestamps
            && (meta.mtime() != dst_meta.mtime()
                || meta.mtime_nsec() != dst_meta.mtime_nsec()
                || meta.atime() != dst_meta.atime()
                || meta.atime_nsec() != dst_meta.atime_nsec());

        if need_owner
            && let Err(e) = lchown(&target, Some(meta.uid()), Some(meta.gid()))
        {
            warn!("Failed to sync ownership for directory {target:?}: {e}");
        }
        if need_xattrs
            && let Err(e) = sync_xattrs(&epath, &target)
        {
            warn!("Failed to sync xattrs for directory {target:?}: {e}");
        }
        if need_perms
            && let Ok(cur_meta) = target.symlink_metadata()
            && let Err(e) = fs::set_permissions(&target, effective_permissions(&meta, &cur_meta))
        {
            warn!("Failed to sync permissions for directory {target:?}: {e}");
        }
        if need_times
            && let Err(e) = copy_timestamps_path(&meta, &target)
        {
            warn!("Failed to sync timestamps for directory {target:?}: {e}");
        }
    }

    Ok(())
}
