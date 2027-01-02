//! Append-only JSONL crash-recovery journal for editor commands.
//!
//! Each line stores the project path and one serialized [`Command`]. Every
//! append is flushed and fsynced before returning. Corruption is reported with
//! the exact 1-based line number and a plain-language next step.

use crate::errors::{err, io_err};
use crate::format::{parent_dir, read_project};
use opencut_core::command::Command;
use opencut_core::editor::Editor;
use opencut_core::error::{CoreError, ErrorCode};
use opencut_core::model::Project;
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::{Write, BufRead, BufReader};
use std::path::{Path, PathBuf};

/// Maximum journal size accepted for replay (64 MiB).
pub const MAX_JOURNAL_BYTES: u64 = 64 * 1024 * 1024;
/// Maximum number of journal entries accepted for replay.
pub const MAX_JOURNAL_ENTRIES: usize = 200_000;
/// Maximum length of a single JSONL line.
pub const MAX_LINE_BYTES: usize = 1024 * 1024;

const CORRUPTION_NEXT_STEP: &str =
    "Restore the last saved project from .bak1, or discard the recovery journal to start from the last saved project. Your files were not modified.";

/// One journal record: the project it belongs to plus one editor command.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct JournalEntry {
    pub project_path: String,
    pub command: Command,
}

/// Append-only journal of unapplied editor commands.
#[derive(Clone, Debug)]
pub struct RecoveryJournal {
    journal_path: PathBuf,
    project_path: PathBuf,
}

impl RecoveryJournal {
    /// Creates a journal handle bound to one project file.
    pub fn new(journal_path: impl Into<PathBuf>, project_path: impl Into<PathBuf>) -> Self {
        Self {
            journal_path: journal_path.into(),
            project_path: project_path.into(),
        }
    }

    /// Path of the JSONL journal file.
    pub fn journal_path(&self) -> &Path {
        &self.journal_path
    }

    /// Path of the project file this journal belongs to.
    pub fn project_path(&self) -> &Path {
        &self.project_path
    }

    /// Whether the journal file currently exists.
    pub fn exists(&self) -> bool {
        self.journal_path.exists()
    }

    /// Appends one command and fsyncs the journal before returning.
    pub fn append(&self, command: &Command) -> Result<(), CoreError> {
        let entry = JournalEntry {
            project_path: self.project_path.to_string_lossy().into_owned(),
            command: command.clone(),
        };
        let line = serde_json::to_string(&entry).map_err(|e| {
            CoreError::with_detail(
                ErrorCode::InvalidInput,
                "The editor command could not be serialized into the recovery journal.",
                "Try the command again; if it keeps failing, restart OpenCut.",
                e.to_string(),
            )
        })?;
        if line.len() > MAX_LINE_BYTES {
            return Err(err(
                ErrorCode::LimitExceeded,
                format!(
                    "A recovery journal entry is {} bytes, above the {} byte limit.",
                    line.len(),
                    MAX_LINE_BYTES
                ),
                "Save the project to clear the journal, then retry the command.",
            ));
        }
        let bytes = format!("{line}\n");
        let byte_len = bytes.len() as u64;

        let parent = parent_dir(&self.journal_path);
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(&parent).map_err(|e| {
                io_err(
                    e,
                    &parent,
                    "create the recovery journal folder",
                    "Check that the folder is writable and try again.",
                )
            })?;
        }

        let mut existing_lines = 0usize;
        if self.journal_path.exists() {
            let meta = fs::metadata(&self.journal_path).map_err(|e| {
                io_err(
                    e,
                    &self.journal_path,
                    "read the recovery journal metadata",
                    "Check that the journal file is accessible, then try again.",
                )
            })?;
            if meta
                .len()
                .checked_add(byte_len)
                .is_none_or(|total| total > MAX_JOURNAL_BYTES)
            {
                return Err(err(
                    ErrorCode::LimitExceeded,
                    format!(
                        "The recovery journal has reached its size limit of {} MiB.",
                        MAX_JOURNAL_BYTES / (1024 * 1024)
                    ),
                    "Save the project to clear the recovery journal, then continue editing.",
                ));
            }
            let file = File::open(&self.journal_path).map_err(|e| {
                io_err(
                    e,
                    &self.journal_path,
                    "open the recovery journal to count entries",
                    "Check that the journal is readable, then try again.",
                )
            })?;
            for line_result in BufReader::new(file).split(b'\n') {
                let chunk = line_result.map_err(|e| {
                    io_err(
                        e,
                        &self.journal_path,
                        "read the recovery journal",
                        "Restore a backup or discard the journal, then try again.",
                    )
                })?;
                if !chunk.is_empty() {
                    existing_lines += 1;
                }
            }
            if existing_lines >= MAX_JOURNAL_ENTRIES {
                return Err(err(
                    ErrorCode::LimitExceeded,
                    format!(
                        "The recovery journal has reached its limit of {} commands.",
                        MAX_JOURNAL_ENTRIES
                    ),
                    "Save the project to clear the recovery journal, then continue editing.",
                ));
            }
        }

        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.journal_path)
            .map_err(|e| {
                io_err(
                    e,
                    &self.journal_path,
                    "open the recovery journal for appending",
                    "Check that the folder is writable and try again.",
                )
            })?;
        file.write_all(bytes.as_bytes()).map_err(|e| {
            io_err(
                e,
                &self.journal_path,
                "append a command to the recovery journal",
                "Check free disk space and try again.",
            )
        })?;
        file.flush().map_err(|e| {
            io_err(
                e,
                &self.journal_path,
                "flush the recovery journal",
                "Check that your storage device is healthy, then try again.",
            )
        })?;
        file.sync_all().map_err(|e| {
            io_err(
                e,
                &self.journal_path,
                "sync the recovery journal to disk",
                "Check that your storage device is healthy, then try again.",
            )
        })?;
        Ok(())
    }

    /// Reads and strictly parses all journal entries, reporting exact line numbers.
    pub fn entries(&self) -> Result<Vec<JournalEntry>, CoreError> {
        if !self.journal_path.exists() {
            return Ok(Vec::new());
        }
        let meta = fs::metadata(&self.journal_path).map_err(|e| {
            io_err(
                e,
                &self.journal_path,
                "read the recovery journal metadata",
                "Check that the file is accessible, then try again.",
            )
        })?;
        if meta.len() > MAX_JOURNAL_BYTES {
            return Err(err(
                ErrorCode::LimitExceeded,
                format!(
                    "The recovery journal is larger than the {} MiB safety limit.",
                    MAX_JOURNAL_BYTES / (1024 * 1024)
                ),
                CORRUPTION_NEXT_STEP,
            ));
        }
        let raw = fs::read(&self.journal_path).map_err(|e| {
            io_err(
                e,
                &self.journal_path,
                "read the recovery journal",
                CORRUPTION_NEXT_STEP,
            )
        })?;

        let mut out = Vec::new();
        let mut start = 0usize;
        let mut line_no = 0usize;
        // Split on '\n'; the final empty slice after a trailing newline is not a line.
        while start <= raw.len() {
            let end = raw[start..]
                .iter()
                .position(|&b| b == b'\n')
                .map(|p| start + p)
                .unwrap_or(raw.len());
            if end == raw.len() && end == start {
                break;
            }
            line_no += 1;
            let slice = &raw[start..end];
            if slice.iter().all(u8::is_ascii_whitespace) {
                return Err(corrupt_at(line_no, "the line is empty"));
            }
            if slice.len() > MAX_LINE_BYTES {
                return Err(corrupt_at(line_no, "the line exceeds the maximum entry length"));
            }
            let entry: JournalEntry = serde_json::from_slice(slice).map_err(|e| {
                corrupt_at(
                    line_no,
                    &format!("it is not a valid journal record ({e})"),
                )
            })?;
            if entry.project_path != self.project_path.to_string_lossy() {
                return Err(corrupt_at(
                    line_no,
                    &format!(
                        "it belongs to \"{}\" instead of \"{}\"",
                        entry.project_path,
                        self.project_path.display()
                    ),
                ));
            }
            out.push(entry);
            if out.len() > MAX_JOURNAL_ENTRIES {
                return Err(err(
                    ErrorCode::LimitExceeded,
                    format!(
                        "The recovery journal contains more than {} commands.",
                        MAX_JOURNAL_ENTRIES
                    ),
                    CORRUPTION_NEXT_STEP,
                ));
            }
            if end == raw.len() {
                break;
            }
            start = end + 1;
        }
        Ok(out)
    }

    /// Replays every journal command onto `project`, returning the recovered editor.
    pub fn replay(&self, project: &Project) -> Result<Editor, CoreError> {
        let entries = self.entries()?;
        let mut editor = Editor::new(project.clone());
        for (idx, entry) in entries.iter().enumerate() {
            let line_no = idx + 1;
            editor.execute(entry.command.clone()).map_err(|e| {
                CoreError::with_detail(
                    e.code,
                    format!(
                        "The recovery journal command on line {} could not be applied: {}",
                        line_no, e.message
                    ),
                    CORRUPTION_NEXT_STEP,
                    e.detail.clone().unwrap_or_else(|| e.to_string()),
                )
            })?;
        }
        Ok(editor)
    }

    /// Removes the journal file (no-op when it does not exist).
    pub fn clear(&self) -> Result<(), CoreError> {
        match fs::remove_file(&self.journal_path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(io_err(
                e,
                &self.journal_path,
                "clear the recovery journal",
                "Check file permissions, then try saving again. Your project file is intact.",
            )),
        }
    }

    /// Explicitly discards unsaved commands recorded in the journal.
    pub fn discard(&self) -> Result<(), CoreError> {
        self.clear()
    }

    /// Whether the journal has uncommitted commands newer than `project_file`.
    pub fn is_newer_than_project(&self, project_file: &Path) -> Result<bool, CoreError> {
        if !self.journal_path.exists() {
            return Ok(false);
        }
        let journal_time = fs::metadata(&self.journal_path)
            .and_then(|m| m.modified())
            .map_err(|e| {
                io_err(
                    e,
                    &self.journal_path,
                    "read the recovery journal timestamp",
                    CORRUPTION_NEXT_STEP,
                )
            })?;
        let project_time = match fs::metadata(project_file).and_then(|m| m.modified()) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(true),
            Err(e) => {
                return Err(io_err(
                    e,
                    project_file,
                    "read the project timestamp",
                    "Check that the project file is accessible, then try again.",
                ));
            }
        };
        Ok(journal_time >= project_time)
    }

    /// Loads `project_file` and replays the journal onto it if the journal is newer.
    ///
    /// Returns `Ok(None)` when there is no pending recovery.
    pub fn recover(&self, project_file: &Path) -> Result<Option<Editor>, CoreError> {
        if !self.is_newer_than_project(project_file)? {
            return Ok(None);
        }
        let project = read_project(project_file)?;
        Ok(Some(self.replay(&project)?))
    }
}

fn corrupt_at(line_no: usize, reason: &str) -> CoreError {
    CoreError::with_detail(
        ErrorCode::InvalidInput,
        format!(
            "The recovery journal is corrupt at line {}: {}.",
            line_no, reason
        ),
        CORRUPTION_NEXT_STEP,
        format!("line {line_no}"),
    )
}
