# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### <!-- 1 -->Bug Fixes

- *(xcp)* `--sync` now correctly overwrites read-only destination files (e.g. `0444`) and replaces entries cleanly (unlinking existing targets before `File::create`) without mutating unrelated hard links or leaving stale xattrs/ACLs.
- *(xcp)* `--sync` now correctly handles type conflicts (including FIFOs/sockets vs regular files, directories, and symlinks) and removes read-only stale directories (`0555`).
- *(xcp)* `--sync` metadata-only changes (permissions, atime, ownership, xattrs/ACLs, or flag changes like adding `--xattrs`/`--ownership`) are now applied in-place without re-copying file contents; `CopyHandle` now applies ownership before permissions so SUID/SGID bits are preserved when ownership matches.
- *(libfs/xcp)* SUID (`0o4000`) and SGID (`0o2000`) bits are now stripped automatically whenever the effective destination UID/GID differs from the source (e.g. running with `--no-ownership`, non-sync copies without `--ownership`, or when `chown` fails).
- *(libfs/xcp)* `copy_owner()` and sync `lchown` paths now skip ownership syscalls when destination UID and GID already match the source (passing `None` for any unchanged ID), avoiding redundant syscalls and spurious warnings on same-owner syncs while logging the underlying OS error on failure.
- *(xcp)* `--sync --dry-run` no longer creates the destination directory or deletes conflicting destination entries, and disables the visual progress bar.
- *(xcp)* `--sync` now works with `--driver parblock` (including `CopyHandle::finalise()` error propagation) as well as `parfile`, and rejects `--sync`/`--sync-full` combined with `--no-clobber` or `--backup`, orphan `--checksum-workers`, symlink sources (without `-L`), and same/nested source/dest paths (both `dest` inside `source` and `source` inside `dest`, including bind mounts via `(dev, ino)` ancestor checks).
- *(xcp)* `--sync --hardlinks` now defers hard-link creation to a post-copy pass (`apply_hardlinks()`) so first-occurrence `nlink > 1` files copy and checksum in parallel across both `parfile` and `parblock` with consistent checksum error propagation and `--dry-run` notices.
- *(xcp)* `copy_special_file()` now only removes conflicting directories in `--sync` mode (preserving upstream `EISDIR` behavior in normal copies), no longer fails with `ENOENT` on non-Linux platforms where `fallback::copy_node()` skips creation, and respects `--no-perms`. `CopyHandle::finalise_copy()` now copies xattrs when `--no-perms --xattrs` are combined.
- *(xcp)* `--sync --no-perms` now restores the original permissions of read-only directories temporarily widened to `0700` during the walk (`restore_widened_dirs()`).
- *(xcp)* `--sync --checksum` now matches `rsync -c` by hashing all same-size files regardless of `mtime` (updating `mtime` in-place without re-copying when content matches), and `--sync` automatically uses the coarsest filesystem timestamp granularity (1s for exFAT/ISO9660/SquashFS/HFS+/ReiserFS, 2s for FAT/vfat) whenever either source or destination resides on a coarse-timestamp filesystem.
- *(xcp)* `sync_dir_metadata()` resolves dereferenced directories before syncing xattrs, and `delete_stale()` warns on unreadable non-stale directories.
- *(libfs)* `copy_node()` now uses `meta.rdev()` (instead of `meta.dev()`) and masks `mknodat` mode to `0o0777` (leaving explicit permission application to `copy_special_file()` when `!no_perms`). `copy_xattr()` warns and continues per attribute instead of aborting remaining xattrs/ACLs.

### <!-- 4 -->Performance

- *(xcp)* `--sync` deletion of stale destination entries is now parallelised across `num_cpus` worker threads; independent subtree roots are distributed via a channel and each removed with `remove_dir_all_writable`, eliminating the previous sequential leaf-by-leaf pass and running safely after copy workers complete.

### <!-- 0 -->Added

- *(xcp)* New `--dry-run` flag for `--sync`: reports every planned action (copy, metadata update, delete, create directory, create symlink, hard link) to stdout without modifying any files. Requires `--sync` or `--sync-full`.
- *(xcp)* New `--sync` option to mirror a source directory onto a destination: copies new or changed files (compared by mtime + size), preserves ownership and hard links by default (with `--no-ownership` and `--no-hardlinks` opt-out flags), updates metadata in-place when only metadata changed, recreates symlinks whose target changed, and deletes destination entries absent from the source. Equivalent to `rsync` without block-level deltas. Incompatible with `--no-clobber`; requires exactly one source directory.
- *(xcp)* New `--hardlinks` / `--no-hardlinks` flags for `--sync`: hard-link preservation is enabled by default in `--sync` and `--sync-full` (recreating shared source inodes in the destination and resolving symlink/directory conflicts automatically) and can be disabled with `--no-hardlinks`.
- *(xcp)* New `--no-ownership` flag: disables the default ownership (UID/GID) preservation in `--sync` and `--sync-full`.
- *(xcp)* New `--special` flag: enables copying of special files (character devices, block devices, sockets, FIFOs) during `--sync`. Without this flag, special files are skipped. Also enables block-device copying in normal (non-sync) mode.
- *(xcp)* New `--xattrs` flag for `--sync`: synchronises extended attributes (including POSIX ACLs, stored as xattrs on Linux) even for files and directories that are otherwise unchanged (same mtime and size). Requires `--sync`.
- *(xcp)* New `--sync-full` flag: activates all sync-related options at once (`--sync --special --xattrs`, plus `--ownership` and `--hardlinks` enabled by default in `--sync`); implies `--sync` so it need not be specified separately.
- *(xcp)* New `--checksum` and `--checksum-workers` flags for `--sync`: verify files whose size and mtime match using parallel BLAKE3 hashing (`--checksum-workers` defaults to `0` = logical CPU count, capped to candidate count) and re-copy files whose content differs.
- *(xcp)* Shell completions (`completions/xcp.bash`, `completions/xcp.fish`, `completions/xcp.zsh`) updated with all `--sync` and `--checksum` options.

## [0.24.9](https://github.com/tarka/xcp/compare/xcp-v0.24.8...xcp-v0.24.9) - 2026-10-27

### <!-- 4 -->Documentation

- Add SECURITY.md

### <!-- 8 -->Miscellaneous Tasks

- Dependency updates.
- Update release-plz config.
- Dependency update

### Other

- Typo

## [0.24.8](https://github.com/tarka/xcp/compare/xcp-v0.24.7...xcp-v0.24.8) - 2026-05-03

### <!-- 1 -->Bug Fixes

- *(xcp)* Update rand to latest and fix API usage.
- *(xcp)* treat source roots that are symlinks the same as deeper symlinks

## [0.24.7](https://github.com/tarka/xcp/compare/xcp-v0.24.6...xcp-v0.24.7) - 2026-02-06

### Other

- Remove warnings->error override as we will get these with cross-platform compilation.
- Add warning about reflinking on Mac.
- Tag already includes `xcp`

## [0.24.6](https://github.com/tarka/xcp/compare/xcp-v0.24.5...xcp-v0.24.6) - 2026-02-06

### Other

- More tweaks to release-plz workflow.
- Convert to using a GH PAT token for release-plz to allow binary releases.

## [0.24.5](https://github.com/tarka/xcp/compare/xcp-v0.24.4...xcp-v0.24.5) - 2026-02-06

### Other

- Fix release binary matcher.

## [0.24.4](https://github.com/tarka/xcp/compare/xcp-v0.24.3...xcp-v0.24.4) - 2026-02-06

### <!-- 4 -->Performance

- Add optimised release profile

### Other

- Add Mac to released binaries.
- Initial release-binaries workflow.
- Add license file
- Update dependencies, including a security issue with `time`

## [0.24.3](https://github.com/tarka/xcp/compare/xcp-v0.24.2...xcp-v0.24.3) - 2026-01-29

Minor maintenance release:

- Releases are now performed with release-plz.
- Add a short AI-contributions policy.

### Other

- Add release-plz config.
- Minor dependency bump.
- Ignore emacs rust-analyser settings.
- Change default branch from 'main' to 'master'
- Include AI Contribution Policy in README
- Bump dependencies.
- Add release-plz workflow.
- Fix root test.
- Update github tests with rust helper actions.
- Add emacs restore files to .gitignore.
- Minor clippy improvement.
- Remove circleci from badges.
- Remove circleci builds as they're not kept up to date currently.
