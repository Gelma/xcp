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

//! Parallelise copying at the file level. This can improve speed on
//! modern NVME devices, but can bottleneck on larger files.

use crossbeam_channel as cbc;
use log::{debug, error, info};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;

use crate::config::Config;
use crate::drivers::CopyDriver;
use crate::errors::{Result, XcpError};
use crate::feedback::{StatusUpdate, StatusUpdater};
use crate::operations::{
    apply_hardlinks, copy_special_file, delete_stale, restore_widened_dirs, sync_dir_metadata,
    sync_walker, tree_walker, CopyHandle, Operation, SyncPlan,
};

// ********************************************************************** //

pub struct Driver {
    config: Arc<Config>,
}

impl Driver {
    pub fn new(config: Arc<Config>) -> Result<Self> {
        Ok(Self {
            config,
        })
    }
}

impl CopyDriver for Driver {
    fn copy(&self, sources: Vec<PathBuf>, dest: &Path, stats: Arc<dyn StatusUpdater>) -> Result<()> {
        let (work_tx, work_rx) = cbc::unbounded();

        // Save the sync source before it is moved into the walker thread so we
        // can apply directory timestamps after all workers have finished.
        let sync_source: Option<PathBuf> = if self.config.sync {
            sources.first().cloned()
        } else {
            None
        };

        // Thread which walks the file tree and sends jobs to the
        // workers. The worker tx channel is moved to the walker so it is
        // closed, which will cause the workers to shutdown on completion.
        let walk_worker = {
            let sc = stats.clone();
            let d = dest.to_path_buf();
            let o = self.config.clone();
            thread::spawn(move || -> Result<Option<SyncPlan>> {
                if o.sync {
                    let source = sources.into_iter().next()
                        .ok_or(XcpError::InvalidSource("Sync mode requires exactly one source"))?;
                    let plan = sync_walker(&source, &d, &o, work_tx, sc)?;
                    Ok(Some(plan))
                } else {
                    tree_walker(sources, &d, &o, work_tx, sc)?;
                    Ok(None)
                }
            })
        };

        // Worker threads. Will consume work and then shutdown once the
        // queue is closed by the walker.
        let nworkers = self.config.num_workers();
        let mut joins = Vec::with_capacity(nworkers);
        for _ in 0..nworkers {
            let copy_worker = {
                let wrx = work_rx.clone();
                let sc = stats.clone();
                let conf = self.config.clone();
                thread::spawn(move || copy_worker(wrx, &conf, sc))
            };
            joins.push(copy_worker);
        }

        let sync_plan = walk_worker.join()
            .map_err(|_| XcpError::CopyError("Error walking copy tree".to_string()))??;
        for handle in joins {
            handle.join()
                .map_err(|_| XcpError::CopyError("Error during copy operation".to_string()))??;
        }

        // Apply deferred hard links, delete stale destination entries, and apply
        // directory metadata after all copy workers have finished so hard links
        // target final inodes, deletions never race with copies, and worker file
        // creation cannot disturb directory timestamps or permissions.
        if let (Some(source), Some(plan)) = (sync_source, sync_plan) {
            if !self.config.dry_run {
                apply_hardlinks(&plan.hardlinks)?;
            }
            delete_stale(dest, &plan.source_relpaths, &self.config, &stats)?;
            if !self.config.dry_run {
                sync_dir_metadata(&source, dest, &self.config, plan.timestamp_granularity)?;
                if self.config.no_perms {
                    restore_widened_dirs(&plan.widened_dirs);
                }
            }
        }

        Ok(())
    }

}

// ********************************************************************** //

fn copy_worker(work: cbc::Receiver<Operation>, config: &Arc<Config>, updates: Arc<dyn StatusUpdater>) -> Result<()> {
    debug!("Starting copy worker {:?}", thread::current().id());
    for op in work {
        debug!("Received operation {op:?}");

        match op {
            Operation::Copy(from, to) => {
                info!("Worker[{:?}]: Copy {:?} -> {:?}", thread::current().id(), from, to);
                // copy_file() sends back its own updates, but we should
                // send back any errors as they may have occurred
                // before the copy started..
                let r = CopyHandle::new(&from, &to, config).and_then(|mut hdl| {
                    let copied = hdl.copy_file(&updates)?;
                    hdl.finalise()?;
                    Ok(copied)
                });
                if let Err(e) = r {
                    updates.send(StatusUpdate::Error(XcpError::CopyError(e.to_string())))?;
                    error!("Error copying: {from:?} -> {to:?}; aborting.");
                    return Err(e)
                }
            }

            Operation::Link(from, to) => {
                info!("Worker[{:?}]: Symlink {:?} -> {:?}", thread::current().id(), from, to);
                if let Err(e) = symlink(&from, &to) {
                    updates.send(StatusUpdate::Error(XcpError::CopyError(e.to_string())))?;
                    error!("Error symlinking: {from:?} -> {to:?}; aborting.");
                    return Err(e.into());
                }
            }

            Operation::Special(from, to) => {
                info!("Worker[{:?}]: Special file {:?} -> {:?}", thread::current().id(), from, to);
                if let Err(e) = copy_special_file(&from, &to, config) {
                    updates.send(StatusUpdate::Error(XcpError::CopyError(e.to_string())))?;
                    error!("Error copying special file: {from:?} -> {to:?}; aborting.");
                    return Err(e);
                }
            }

        }
    }
    debug!("Copy worker {:?} shutting down", thread::current().id());
    Ok(())
}
