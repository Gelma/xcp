# SpecAI.md — `xcp` Project & `--sync` Specification

## Overview

`xcp` is a multi-threaded Rust implementation of Unix `cp` with progress reporting, Linux kernel optimizations (`copy_file_range`, sparse extent mapping via `FIEMAP`, CoW `FICLONE` reflinks), and `rsync`-like directory mirroring (`--sync`) on branch `gelma`.

## Workspace Layout

- `src/` (`xcp` binary):
  - `main.rs`: CLI argument validation (`opts_check`, `resolve_path`, symlink/nested path checks), driver execution, progress/notice event loop.
  - `options.rs`: `clap` `Opts` parser and `From<&Opts> for Config`.
  - `progress.rs`: `indicatif`-backed `VisualBar` and `NoopBar` (disabled when `--no-progress` or `--dry-run` is active).
- `libxcp/` (copy engine):
  - `config.rs`: `Config` struct (`workers`, `block_size`, `sync`, `preserve_hardlinks`, `copy_special`, `copy_xattrs`, `dry_run`, `checksum`, `checksum_workers`, etc.).
  - `drivers/`: `CopyDriver` trait with `parfile` (file-parallel, default) and `parblock` (block-parallel, feature `parblock`). Both drivers support `--sync`.
  - `operations.rs`: `CopyHandle`, `tree_walker`, `sync_walker`, `parallel_checksum`, `compute_blake3`, `delete_stale`, `parallel_delete`, `sync_dir_metadata`, `copy_special_file`, `remove_dir_all_writable`.
  - `feedback.rs`: `StatusUpdate::{Copied, Size, Error, Notice}` and `ChannelUpdater` / `NoopUpdater`.
- `libfs/` (low-level filesystem primitives):
  - `common.rs`: `copy_xattr`, `copy_permissions`, `copy_timestamps`, `copy_timestamps_path` (`utimensat` with `AtFlags::SYMLINK_NOFOLLOW`), `copy_owner`, `xattrs_differ`, `sync_xattrs`, `sync`.
  - `linux.rs`: `copy_file_bytes`, `copy_file_offset`, `probably_sparse`, `map_extents`, `copy_sparse`, `copy_node` (uses `meta.rdev()` and sets explicit permissions), `reflink`.
  - `fallback.rs`: non-Linux fallback stubs/userspace copy.
- `tests/`: Integration tests (`common.rs`, `linux.rs`, `util.rs`).

## `--sync` Semantics and Lifecycle

`xcp --sync [OPTIONS] <SOURCE_DIR> <DEST_DIR>` mirrors `<SOURCE_DIR>` into `<DEST_DIR>` without block-level deltas:

1. **CLI Validation (`src/main.rs`)**:
   - Rejects `--sync`/`--sync-full` combined with `--no-clobber`.
   - Requires `--hardlinks`, `--xattrs`, `--dry-run`, `--checksum` to be paired with `--sync` or `--sync-full`.
   - Requires exactly one source directory (uses `metadata()` if `--dereference`, `symlink_metadata()` otherwise).
   - Rejects non-directory destinations (including broken symlinks) and same/nested paths (`resolve_path` canonicalizes deepest existing ancestor).

2. **Forward Walk (`sync_walker`)**:
   - Skips all writes/deletes when `config.dry_run` is `true` (never creates `dest`, never deletes conflicts).
   - Directories: created if missing (or replaces blocking non-dir), and kept writable (`0o700` via `ensure_dir_writable`) while workers/deletion run. Final directory metadata is deferred to step 4.
   - Regular files:
     - `needs_content_copy()` compares size and (unless `--no-timestamps`) `mtime` at nanosecond precision.
     - If content changed or target is missing/wrong type: conflicting dirs/non-files are removed, and `CopyHandle::new()` unlinks existing target files before `File::create()` (preventing `EACCES` on `0444`, stale xattrs/ACLs, and corruption of unrelated hard links). `CopyHandle::finalise()` applies metadata in strict POSIX order (`ownership` -> `permissions` -> `timestamps` -> `fsync`) and propagates errors.
     - If content matches (`!needs_content_copy`): when `--checksum` is set, regular files are deferred to `parallel_checksum()` (BLAKE3, `--checksum-workers` threads defaulting to `num_cpus`); mismatched hashes queue `Operation::Copy` (or emit `"would copy (checksum differs)"` in `--dry-run`), while matching hashes (or all matching files when `--checksum` is unset) run `sync_entry_metadata()` to update only changed metadata in-place (`lchown` -> `sync_xattrs` -> `set_permissions` -> `copy_timestamps_path`) without re-copying data.
   - Hard links (`--hardlinks`): first occurrence is copied (or metadata-synced, with inline BLAKE3 check when `--checksum` is set) synchronously in `sync_walker`; subsequent occurrences sharing `(dev, ino)` are linked with `fs::hard_link()`, resolving any type conflicts or unlinked duplicates without re-copying data.
   - Symlinks: recreated if target changed (or wrong type), and `lchown` + `copy_timestamps_path` applied when unchanged or newly created.
   - Special files (`--special`): skipped (and not recorded in `source_relpaths`) unless `--special` is set. When `--special` is set, matching special files (type + `rdev`) get in-place metadata sync; otherwise `copy_special_file()` creates the node and applies metadata.

3. **Stale Deletion (`delete_stale` + `parallel_delete`)**:
   - Runs **after** all copy workers join (avoiding races with workers/backups).
   - Walks `dest`, computes subtree roots absent from `source_relpaths`, and removes them in parallel (`remove_dir_all_writable` restores `0o700` recursively on `PermissionDenied`).

4. **Directory Post-Pass (`sync_dir_metadata`)**:
   - Runs last in `contents_first(true)` (deepest-first) order.
   - Applies `lchown` -> `sync_xattrs` -> `set_permissions` -> `copy_timestamps_path` directly by path (`utimensat` with `SYMLINK_NOFOLLOW`), avoiding `File::open()` so directories without read/write bits (`0555`, `0111`, `0000`) are finalised accurately.

## Security Safeguards

- **SUID/SGID Ownership Protection**: `mask_special_mode_bits()` and `effective_permissions()` in `libfs/src/common.rs` clear `S_ISUID` (`0o4000`) when effective destination `uid != src_uid` and `S_ISGID` (`0o2000`) when `gid != src_gid` (applied in `copy_permissions`, `copy_node`, `copy_special_file`, `sync_entry_metadata`, and `sync_dir_metadata`). This prevents creating SUID/SGID root-owned binaries when copying untrusted directories as `root` without `--ownership` or when `chown`/`lchown` fails.
