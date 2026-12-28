# SpecAI.md — `xcp` Project & `--sync` Specification

## Overview

`xcp` is a multi-threaded Rust implementation of Unix `cp` with progress reporting, Linux kernel optimizations (`copy_file_range`, sparse extent mapping via `FIEMAP`, CoW `FICLONE` reflinks), and `rsync`-like directory mirroring (`--sync` / `--sync-full`) on branch `master`.

## Workspace Layout

- `Makefile`: release/debug build (`make`, `make build`, `make debug`), test (`make test`), and system installation (`make install` -> `/usr/local/bin/xcp` via `sudo`, `make uninstall`, `make clean`).
- `src/` (`xcp` binary):
  - `main.rs`: CLI argument validation (`opts_check`, `resolve_path`, symlink/nested path checks), driver execution, progress/notice event loop.
  - `options.rs`: `clap` `Opts` parser and `From<&Opts> for Config`.
  - `progress.rs`: `indicatif`-backed `VisualBar` and `NoopBar` (disabled when `--no-progress` or `--dry-run` is active).
- `libxcp/` (copy engine):
  - `config.rs`: `Config` struct (`workers`, `block_size`, `sync`, `preserve_hardlinks`, `copy_special`, `copy_xattrs`, `dry_run`, `checksum`, `checksum_workers`, etc.).
  - `drivers/`: `CopyDriver` trait with `parfile` (file-parallel, default) and `parblock` (block-parallel, feature `parblock`). Both drivers support `--sync`.
  - `operations.rs`: `CopyHandle`, `tree_walker`, `sync_walker`, `SyncPlan`, `apply_hardlinks`, `restore_widened_dirs`, `parallel_checksum`, `compute_blake3`, `delete_stale`, `parallel_delete`, `sync_dir_metadata`, `copy_special_file`, `remove_dir_all_writable`.
  - `feedback.rs`: `StatusUpdate::{Copied, Size, Error, Notice}` and `ChannelUpdater` / `NoopUpdater`.
- `libfs/` (low-level filesystem primitives):
  - `common.rs`: `copy_xattr`, `copy_permissions`, `copy_timestamps`, `copy_timestamps_path` (`utimensat` with `AtFlags::SYMLINK_NOFOLLOW`), `copy_owner` (skips `fchown` when UID/GID already match and passes `None` for any unchanged ID), `xattrs_differ`, `sync_xattrs`, `sync`, `TimestampGranularity`.
  - `linux.rs`: `copy_file_bytes`, `copy_file_offset`, `probably_sparse`, `map_extents`, `copy_sparse`, `copy_node` (uses `meta.rdev()` and masks `mknodat` mode to `0o0777`), `fs_timestamp_granularity` (`statfs`-based detection for FAT/exFAT/ISO9660/SquashFS/HFS+/ReiserFS), `reflink`.
  - `fallback.rs`: non-Linux fallback stubs/userspace copy.
- `tests/`: Integration tests (`common.rs`, `linux.rs`, `util.rs`).

## `--sync` Semantics and Lifecycle

`xcp --sync [OPTIONS] <SOURCE_DIR> <DEST_DIR>` mirrors `<SOURCE_DIR>` into `<DEST_DIR>` without block-level deltas:

1. **CLI Validation & Defaults (`src/main.rs`, `src/options.rs`)**:
   - `--sync` enables `Config::ownership` and `Config::preserve_hardlinks` by default (just like `--sync-full`, which additionally enables `copy_special` and `copy_xattrs`). `--no-ownership` and `--no-hardlinks` explicitly opt out of those defaults, while `--ownership` (`-o`) and `--hardlinks` remain accepted for explicitness and backwards compatibility.
   - Rejects conflicting pairs (`--ownership` + `--no-ownership`, `--hardlinks` + `--no-hardlinks`, `--force` + `--no-clobber`).
   - Rejects `--sync`/`--sync-full` combined with `--no-clobber` or `--backup` (since `delete_stale` would immediately remove numbered backup files).
   - Requires `--hardlinks`, `--no-hardlinks`, `--xattrs`, `--dry-run`, `--checksum` to be paired with `--sync` or `--sync-full`, and requires `--checksum-workers` to be paired with `--checksum`.
   - Requires exactly one source directory (uses `metadata()` if `--dereference`, `symlink_metadata()` otherwise).
   - Rejects non-directory destinations (including broken symlinks) and overlapping/nested paths in **both** directions (`canon_src == canon_dest`, `canon_dest.starts_with(&canon_src)`, `canon_src.starts_with(&canon_dest)`) plus `(dev, ino)` ancestor checks (`ancestor_dev_inos`) to catch bind mounts and aliased paths.

2. **Forward Walk (`sync_walker` -> `SyncPlan`)**:
   - Skips all writes/deletes when `config.dry_run` is `true` (never creates `dest`, never deletes conflicts).
   - Directories: created if missing (or replaces blocking non-dir), and kept writable (`0o700` via `ensure_dir_writable`, recording original modes in `SyncPlan::widened_dirs`) while workers/deletion run. Final directory metadata is deferred to step 5 (and original modes are restored via `restore_widened_dirs` when `--no-perms` is active).
   - Regular files (and first occurrence of hard-linked files):
     - `needs_content_copy()` compares size and (unless `--no-timestamps` or `--checksum` is set) `mtime` using `TimestampGranularity::coarsest(fs_timestamp_granularity(source), fs_timestamp_granularity(dest))` (nanosecond on ext4/btrfs/xfs/tmpfs, 1-second on exFAT/ISO9660/SquashFS/HFS+/ReiserFS, 2-second on FAT/vfat).
     - In `--checksum` mode (matching `rsync -c`), all same-size files are deferred to `parallel_checksum()` regardless of `mtime`; matching hashes update `mtime` and other metadata in-place without re-copying data, while mismatched hashes queue `Operation::Copy` (or emit `"would copy (checksum differs)"` in `--dry-run`).
     - If content changed or target is missing/wrong type: conflicting dirs/non-files are removed, and `CopyHandle::new()` unlinks existing target files before `File::create()` (preventing `EACCES` on `0444`, stale xattrs/ACLs, and corruption of unrelated hard links). `CopyHandle::finalise()` applies metadata in strict POSIX order (`ownership` -> `permissions` or `copy_xattr` when `--no-perms --xattrs` -> `timestamps` -> `fsync`) and propagates errors in both `parfile` and `parblock` (via `BlockCopyHandle`).
   - Hard links (enabled by default in `--sync`/`--sync-full`; disabled with `--no-hardlinks`): first occurrence is queued/checksummed in parallel like any regular file (avoiding synchronous bottlenecks on files with external hard links); subsequent occurrences sharing `(dev, ino)` are recorded in `SyncPlan::hardlinks` and applied post-copy in step 3 (or reported as `"would hard link"` in `--dry-run` after `parallel_checksum` completes).
   - Symlinks: recreated if target changed (or wrong type), and `lchown` + `copy_timestamps_path` applied when unchanged or newly created.
   - Special files (`--special`): skipped (and not recorded in `source_relpaths`) unless `--special` is set. When `--special` is set, matching special files (type + `rdev`) get in-place metadata sync; otherwise `copy_special_file()` creates the node (only removing a conflicting directory when `config.sync` is true, skipping metadata gracefully on non-Linux fallback when `to` is not created, and respecting `--no-perms`).

3. **Deferred Hard Links (`apply_hardlinks`)**:
   - Runs after all copy workers join so every `first_dest` has its final inode.
   - For each `(first_dest, target)`, skips if `target` already shares `(dev, ino)` with `first_dest`; otherwise removes conflicting entries and calls `fs::hard_link()`.

4. **Stale Deletion (`delete_stale` + `parallel_delete`)**:
   - Runs **after** all copy workers and `apply_hardlinks()` finish (avoiding races with workers).
   - Walks `dest` (warning on unreadable non-stale directories), computes subtree roots absent from `source_relpaths`, and removes them in parallel across `min(num_workers, roots.len())` threads (`remove_dir_all_writable` restores `0o700` recursively on `PermissionDenied`).

5. **Directory Post-Pass (`sync_dir_metadata`)**:
   - Runs last in `contents_first(true)` (deepest-first) order.
   - Resolves dereferenced source directory paths when `--dereference` is set before syncing xattrs, and applies `lchown` -> `sync_xattrs` -> `set_permissions` -> `copy_timestamps_path` directly by path (`utimensat` with `SYMLINK_NOFOLLOW`), avoiding `File::open()` so directories without read/write bits (`0555`, `0111`, `0000`) are finalised accurately.

## Security Safeguards & Source Directory Protection

- **SUID/SGID Ownership Protection**: `mask_special_mode_bits()` and `effective_permissions()` in `libfs/src/common.rs` clear `S_ISUID` (`0o4000`) when effective destination `uid != src_uid` and `S_ISGID` (`0o2000`) when `gid != src_gid` (applied in `copy_permissions`, `copy_special_file`, `sync_entry_metadata`, and `sync_dir_metadata`). This prevents creating SUID/SGID root-owned binaries when copying untrusted directories as `root` with `--no-ownership` (or non-sync copies without `--ownership`) or when `chown`/`lchown` fails.
- **Source Directory Protection (Analysis of `rsync` vs `xcp`)**:
  - Upstream `rsync` (inspected in `/home/gelma/dev/prg/rsync`) protects source/destination integrity via:
    1. **Device + Inode identity checks (`st_dev`, `st_ino`)**: `sender.c` (`local_server` `--remove-source-files`) refuses to delete a source file whose `(st_dev, st_ino)` matches the destination; `generator.c` verifies `(st_dev, st_ino)` for `--link-dest`; `delete.c` re-verifies `(st_dev, st_ino)` before restoring permissions to prevent TOCTOU swaps.
    2. **IO-error deletion abort (`generator.c`)**: `if (io_error & IOERR_GENERAL && !ignore_errors)` aborts all deletions when any source I/O error occurred so a partial source scan can never wipe the destination.
    3. **Mount-point pinning (`generator.c`, `delete.c`)**: refuses to delete mount points (`FLAG_MOUNT_DIR`) and pins their parent directories.
    4. **Limitation in `rsync`**: because `rsync` is client/server and may operate across hosts, it does not perform upfront local path-containment checks (`rsync -a --delete /a/b/ /a/` will delete `/a/b/` unless excluded).
  - `xcp --sync` is strictly local and enforces stronger upfront + runtime protections:
    1. **Canonical path containment in both directions** (`src/main.rs`): rejects `canon_src == canon_dest`, `canon_dest.starts_with(&canon_src)` (dest inside source -> infinite recursion), and `canon_src.starts_with(&canon_dest)` (source inside dest -> `delete_stale` would delete the source tree).
    2. **Device + Inode ancestor walk (`ancestor_dev_inos`)**: collects `(dev, ino)` of `source`, `dest`, and all existing ancestors up to `/`, rejecting any overlap (catches bind mounts, symlinked mount trees, and path aliases where canonical string prefixes differ).
    3. **Abort deletions on walk/copy error**: `sync_walker` and copy workers propagate errors via `?` and abort before `delete_stale()` ever executes (matching `rsync`'s `IOERR_GENERAL` deletion-abort guarantee).
    4. **Unlink-before-create in `CopyHandle::new()`**: when `config.sync` is true, existing destination entries are unlinked before `File::create()`, so even if a destination file shares an inode with a source or external hard link, the source inode is never truncated or mutated in-place.
