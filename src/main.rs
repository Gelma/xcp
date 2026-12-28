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

mod options;
mod progress;

use std::collections::HashSet;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::{result, thread};
use std::sync::Arc;

use glob::{glob, Paths};
use libxcp::config::{Backup, Config, Reflink};
use libxcp::drivers::load_driver;
use libxcp::errors::{Result, XcpError};
use libxcp::feedback::{ChannelUpdater, StatusUpdate, StatusUpdater};
use log::{error, info, warn};

use crate::options::Opts;

fn init_logging(opts: &Opts) -> Result<()> {
    use simplelog::{ColorChoice, Config, SimpleLogger, TermLogger, TerminalMode};

    TermLogger::init(
        opts.log_level(),
        Config::default(),
        TerminalMode::Mixed,
        ColorChoice::Auto,
    ).or_else(
        |_| SimpleLogger::init(opts.log_level(), Config::default())
    )?;

    Ok(())
}

// Expand a list of file-paths or glob-patterns into a list of concrete paths.
// FIXME: This currently eats non-existent files that are not
// globs. Should we convert empty glob results into errors?
fn expand_globs(patterns: &[String]) -> Result<Vec<PathBuf>> {
    let paths = patterns.iter()
        .map(|s| glob(s.as_str()))
        .collect::<result::Result<Vec<Paths>, _>>()?
        .iter_mut()
        // Force resolve each glob Paths iterator into a vector of the results...
        .map::<result::Result<Vec<PathBuf>, _>, _>(Iterator::collect)
        // And lift all the results up to the top.
        .collect::<result::Result<Vec<Vec<PathBuf>>, _>>()?
        .iter()
        .flat_map(ToOwned::to_owned)
        .collect::<Vec<PathBuf>>();

    Ok(paths)
}

fn expand_sources(source_list: &[String], opts: &Opts) -> Result<Vec<PathBuf>> {
    if opts.glob {
        expand_globs(source_list)
    } else {
        let pb = source_list.iter()
            .map(PathBuf::from)
            .collect::<Vec<PathBuf>>();
        Ok(pb)
    }
}

fn opts_check(opts: &Opts) -> Result<()> {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    if opts.reflink == Reflink::Never {
        warn!("--reflink=never is selected, however the Linux kernel may override this.");
    }
    #[cfg(target_os = "macos")]
    if opts.reflink == Reflink::Always {
        warn!("--reflink is unsupported on Mac.");
    }

    if opts.no_clobber && opts.force {
        return Err(XcpError::InvalidArguments("--force and --noclobber cannot be set at the same time.".to_string()).into());
    }
    if opts.ownership && opts.no_ownership {
        return Err(XcpError::InvalidArguments("--ownership and --no-ownership cannot be set at the same time.".to_string()).into());
    }
    if opts.hardlinks && opts.no_hardlinks {
        return Err(XcpError::InvalidArguments("--hardlinks and --no-hardlinks cannot be set at the same time.".to_string()).into());
    }
    let effective_sync = opts.sync || opts.sync_full;
    if effective_sync && opts.no_clobber {
        return Err(XcpError::InvalidArguments("--sync and --no-clobber cannot be set at the same time.".to_string()).into());
    }
    if effective_sync && opts.backup != Backup::None {
        return Err(XcpError::InvalidArguments("--sync and --backup cannot be set at the same time.".to_string()).into());
    }
    if opts.hardlinks && !effective_sync {
        return Err(XcpError::InvalidArguments("--hardlinks requires --sync or --sync-full".to_string()).into());
    }
    if opts.no_hardlinks && !effective_sync {
        return Err(XcpError::InvalidArguments("--no-hardlinks requires --sync or --sync-full".to_string()).into());
    }
    if opts.xattrs && !effective_sync {
        return Err(XcpError::InvalidArguments("--xattrs requires --sync or --sync-full".to_string()).into());
    }
    if opts.dry_run && !effective_sync {
        return Err(XcpError::InvalidArguments("--dry-run requires --sync or --sync-full".to_string()).into());
    }
    if opts.checksum && !effective_sync {
        return Err(XcpError::InvalidArguments("--checksum requires --sync or --sync-full".to_string()).into());
    }
    if opts.checksum_workers != 0 && !opts.checksum {
        return Err(XcpError::InvalidArguments("--checksum-workers requires --checksum".to_string()).into());
    }
    Ok(())
}

fn main() -> Result<()> {
    let opts = Opts::from_args()?;
    init_logging(&opts)?;
    opts_check(&opts)?;

    let (dest, source_patterns) = match opts.target_directory {
        Some(ref d) => { (d, opts.paths.as_slice()) }
        None => {
            opts.paths.split_last().ok_or(XcpError::InvalidArguments("Insufficient arguments".to_string()))?
        }
    };
    let dest = PathBuf::from(dest);

    let sources = expand_sources(source_patterns, &opts)?;
    let effective_sync = opts.sync || opts.sync_full;
    if sources.is_empty() {
        return Err(XcpError::InvalidSource("No source files found.").into());
    } else if !effective_sync && !dest.is_dir() {
        if sources.len() == 1 && sources[0].is_dir() && dest.exists() {
            return Err(XcpError::InvalidDestination("Cannot copy a directory to a file.").into());
        } else if sources.len() > 1 {
            return Err(XcpError::InvalidDestination("Multiple sources and destination is not a directory.").into());
        }
    }

    // Sanity-check all sources up-front
    if effective_sync {
        if sources.len() != 1 {
            return Err(XcpError::InvalidArguments("--sync requires exactly one source directory".to_string()).into());
        }
        let src_meta = if opts.dereference {
            sources[0].metadata()
        } else {
            sources[0].symlink_metadata()
        }
        .map_err(|_| XcpError::InvalidSource("Source does not exist, or perhaps you lack permission to access it."))?;
        if !src_meta.file_type().is_dir() {
            return Err(XcpError::InvalidArguments("--sync source must be a directory".to_string()).into());
        }
        if let Ok(dst_meta) = dest.symlink_metadata()
            && !dst_meta.file_type().is_dir()
        {
            return Err(XcpError::InvalidArguments("--sync destination must be a directory or must not exist".to_string()).into());
        }
        let canon_src = sources[0].canonicalize().unwrap_or_else(|_| sources[0].clone());
        let canon_dest = resolve_path(&dest).unwrap_or_else(|_| dest.clone());
        if canon_src == canon_dest {
            return Err(XcpError::InvalidSource("Source is same as destination").into());
        }
        if canon_dest.starts_with(&canon_src) {
            return Err(XcpError::InvalidSource("Cannot copy a directory into itself").into());
        }
        if canon_src.starts_with(&canon_dest) {
            return Err(XcpError::InvalidSource("Cannot sync a directory into one of its ancestors (would delete source)").into());
        }
        // Device/inode ancestor check: catches bind mounts and aliased paths
        // where canonical path prefixes do not overlap.
        let src_id = (src_meta.dev(), src_meta.ino());
        if let Ok(dst_meta) = dest.metadata() {
            let dst_id = (dst_meta.dev(), dst_meta.ino());
            if src_id == dst_id {
                return Err(XcpError::InvalidSource("Source is same as destination").into());
            }
            if ancestor_dev_inos(&canon_src).contains(&dst_id) {
                return Err(XcpError::InvalidSource("Cannot sync a directory into one of its ancestors (would delete source)").into());
            }
        }
        if ancestor_dev_inos(&canon_dest).contains(&src_id) {
            return Err(XcpError::InvalidSource("Cannot copy a directory into itself").into());
        }
    } else {
        for source in &sources {
            info!("Copying source {source:?} to {dest:?}");
            let metadata = source.symlink_metadata().map_err(|_|
                XcpError::InvalidSource("Source does not exist, or perhaps you lack permission to access it.")
            )?;

            if metadata.is_dir() && !opts.recursive {
                return Err(XcpError::InvalidSource("Source is directory and --recursive not specified.").into());
            }
            if source == &dest {
                return Err(XcpError::InvalidSource("Cannot copy a directory into itself").into());
            }

            let sourcedir = source
                .components()
                .next_back()
                .ok_or(XcpError::InvalidSource("Failed to find source directory name."))?;

            let target_base = if dest.exists() && dest.is_dir() && !opts.no_target_directory {
                dest.join(sourcedir)
            } else {
                dest.to_path_buf()
            };

            if source == &target_base {
                return Err(XcpError::InvalidSource("Source is same as destination").into());
            }
        }
    }


    // ========== Start copy ============

    let config = Arc::new(Config::from(&opts));
    let driver = load_driver(opts.driver, &config)?;

    let updater = ChannelUpdater::new(&config);
    let stat_rx = updater.rx_channel();
    let stats: Arc<dyn StatusUpdater> = Arc::new(updater);

    let handle = thread::spawn(move || -> Result<()> {
        driver.copy(sources, &dest, stats)
    });


    // ========== Collect output and display ============

    let pb = progress::create_bar(&opts, 0)?;

    // Gather the results as we go; our end of the channel has been
    // moved to the driver call and will end when drained.
    for stat in stat_rx {
        match stat {
            StatusUpdate::Copied(v) => pb.inc(v),
            StatusUpdate::Size(v) => pb.inc_size(v),
            StatusUpdate::Error(e) => {
                // FIXME: Optional continue?
                error!("Received error: {e}");
                return Err(e.into());
            }
            StatusUpdate::Notice(msg) => println!("{msg}"),
        }
    }

    handle.join()
        .map_err(|_| XcpError::CopyError("Error during copy operation".to_string()))??;

    info!("Copy complete");
    pb.end();

    Ok(())
}

/// Resolve a possibly non-existent path by canonicalizing its deepest existing
/// ancestor and appending the remaining path components.
fn resolve_path(path: &Path) -> std::io::Result<PathBuf> {
    let abs = std::path::absolute(path)?;
    let mut suffix = Vec::new();
    let mut cur = abs.as_path();
    while !cur.exists() {
        if let Some(name) = cur.file_name() {
            suffix.push(name.to_os_string());
        } else {
            break;
        }
        match cur.parent() {
            Some(p) => cur = p,
            None => break,
        }
    }
    let mut base = if cur.exists() {
        cur.canonicalize()?
    } else {
        cur.to_path_buf()
    };
    for part in suffix.into_iter().rev() {
        base.push(part);
    }
    Ok(base)
}

/// Collect `(dev, ino)` pairs for `path` (if it exists) and all of its
/// existing ancestor directories up to `/`.
fn ancestor_dev_inos(path: &Path) -> HashSet<(u64, u64)> {
    let mut ids = HashSet::new();
    let mut cur = Some(path);
    while let Some(p) = cur {
        if let Ok(meta) = p.metadata() {
            ids.insert((meta.dev(), meta.ino()));
        }
        cur = p.parent();
    }
    ids
}
