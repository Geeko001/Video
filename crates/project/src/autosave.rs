//! Deterministic rotating autosave.
//!
//! The caller owns the clock and passes `now_ticks` explicitly; this module
//! never reads the system clock or generates randomness. Before overwriting the
//! main project file, the previous file is rotated through `.bak1`, `.bak2`,
//! and `.bak3` (oldest dropped).

use crate::errors::err;
use crate::format::{copy_file_atomic, create_temp_path, parent_dir, rename_replace, write_project_atomic};
use crate::validate::MAX_AUTOSAVE_SECONDS;
use opencut_core::error::{CoreError, ErrorCode};
use opencut_core::model::Project;
use opencut_core::time::{TICKS_PER_SECOND, Tick};
use std::fs;
use std::path::{Path, PathBuf};

/// Default autosave period in seconds.
pub const DEFAULT_AUTOSAVE_SECONDS: u32 = 30;
/// Number of rotating backup files kept.
pub const BACKUP_COUNT: u8 = 3;

/// Manages periodic atomic saves and rotating backups for one project file.
#[derive(Clone, Debug)]
pub struct AutosaveManager {
    project: Project,
    project_path: PathBuf,
    interval_seconds: u32,
    interval_ticks: Tick,
    last_autosave_tick: Option<Tick>,
    last_saved_generation: u64,
}

impl AutosaveManager {
    /// Creates an autosave manager for `project_path`.
    ///
    /// `interval_seconds` of `0` autosaves on every changed generation.
    pub fn new(
        project_path: impl Into<PathBuf>,
        project: &Project,
        interval_seconds: u32,
    ) -> Result<Self, CoreError> {
        let interval_ticks = checked_interval_ticks(interval_seconds)?;
        Ok(Self {
            project: project.clone(),
            project_path: project_path.into(),
            interval_seconds,
            interval_ticks,
            last_autosave_tick: None,
            last_saved_generation: 0,
        })
    }

    /// Releases the borrowed project state held by the manager.
    pub fn project(&self) -> &Project {
        &self.project
    }

    /// Replaces the project snapshot that will be written on the next autosave.
    pub fn set_project(&mut self, project: &Project) {
        self.project = project.clone();
    }

    /// Path of the main project file.
    pub fn project_path(&self) -> &Path {
        &self.project_path
    }

    /// Configured autosave period in seconds.
    pub fn interval_seconds(&self) -> u32 {
        self.interval_seconds
    }

    /// Configured autosave period in ticks.
    pub fn interval_ticks(&self) -> Tick {
        self.interval_ticks
    }

    /// Changes the autosave period with checked arithmetic.
    pub fn set_interval_seconds(&mut self, seconds: u32) -> Result<(), CoreError> {
        self.interval_ticks = checked_interval_ticks(seconds)?;
        self.interval_seconds = seconds;
        Ok(())
    }

    /// Tick of the last successful autosave, if any.
    pub fn last_autosave_tick(&self) -> Option<Tick> {
        self.last_autosave_tick
    }

    /// Generation that was last saved successfully.
    pub fn last_saved_generation(&self) -> u64 {
        self.last_saved_generation
    }

    /// Path of rotating backup `.bak{index}` (index is 1..=3).
    pub fn backup_path(&self, index: u8) -> PathBuf {
        let name = self
            .project_path
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "project".to_string());
        let backup = format!("{name}.bak{index}");
        match self.project_path.parent() {
            Some(dir) if !dir.as_os_str().is_empty() => dir.join(backup),
            _ => PathBuf::from(backup),
        }
    }

    /// Saves if `dirty_generation` changed and the configured interval elapsed.
    ///
    /// Returns `Ok(true)` when a save was written, `Ok(false)` when it was not
    /// yet time. Any I/O failure is returned to the caller with a next step.
    pub fn maybe_autosave(
        &mut self,
        dirty_generation: u64,
        now_ticks: Tick,
    ) -> Result<bool, CoreError> {
        self.maybe_autosave_with(&self.project.clone(), dirty_generation, now_ticks)
    }

    /// Same as [`Self::maybe_autosave`], using the supplied `project` snapshot.
    pub fn maybe_autosave_with(
        &mut self,
        project: &Project,
        dirty_generation: u64,
        now_ticks: Tick,
    ) -> Result<bool, CoreError> {
        if now_ticks < 0 {
            return Err(err(
                ErrorCode::InvalidTime,
                format!("Autosave received a negative clock value ({} ticks).", now_ticks),
                "Pass a monotonic non-negative tick count from the caller's clock.",
            ));
        }
        if dirty_generation == self.last_saved_generation {
            return Ok(false);
        }
        if let Some(last) = self.last_autosave_tick {
            let due = last.checked_add(self.interval_ticks).ok_or_else(|| {
                err(
                    ErrorCode::OutOfRange,
                    "The next autosave time overflows the tick range.",
                    "Reset the autosave clock or use a smaller time value, then try again.",
                )
            })?;
            if now_ticks < due {
                return Ok(false);
            }
        }

        self.rotate_backups()?;
        write_project_atomic(&self.project_path, project)?;
        self.project = project.clone();
        self.last_autosave_tick = Some(now_ticks);
        self.last_saved_generation = dirty_generation;
        Ok(true)
    }

    /// Rotates the existing main project file into `.bak1`..`.bak3`.
    ///
    /// `.bak3` is discarded, `.bak2` becomes `.bak3`, `.bak1` becomes `.bak2`,
    /// and a fresh copy of the main file becomes `.bak1`. The main file is left
    /// untouched by rotation itself.
    pub fn rotate_backups(&self) -> Result<(), CoreError> {
        let main = &self.project_path;
        if !main.exists() {
            return Ok(());
        }
        let parent = parent_dir(main);
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(&parent).map_err(|e| {
                crate::errors::io_err(
                    e,
                    &parent,
                    "create the backup folder",
                    "Check that the folder is writable and try again.",
                )
            })?;
        }

        let bak1 = self.backup_path(1);
        let bak2 = self.backup_path(2);
        let bak3 = self.backup_path(3);
        let staged = create_temp_path(&bak1, "bak");
        let result = (|| -> Result<(), CoreError> {
            copy_file_atomic(main, &staged)?;
            if bak2.exists() {
                rename_replace(&bak2, &bak3)?;
            }
            if bak1.exists() {
                rename_replace(&bak1, &bak2)?;
            }
            rename_replace(&staged, &bak1)
        })();
        if result.is_err() {
            let _ = fs::remove_file(&staged);
        }
        result
    }
}

fn checked_interval_ticks(seconds: u32) -> Result<Tick, CoreError> {
    if seconds > MAX_AUTOSAVE_SECONDS {
        return Err(err(
            ErrorCode::OutOfRange,
            format!(
                "An autosave interval of {} seconds is too large (maximum {} seconds).",
                seconds, MAX_AUTOSAVE_SECONDS
            ),
            "Choose an interval between 0 and 86400 seconds.",
        ));
    }
    TICKS_PER_SECOND
        .checked_mul(i64::from(seconds))
        .ok_or_else(|| {
            err(
                ErrorCode::OutOfRange,
                "The autosave interval exceeds the supported tick range.",
                "Choose a smaller interval in seconds.",
            )
        })
}
