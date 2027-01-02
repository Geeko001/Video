//! Project file I/O, migration, validation, autosave, crash recovery and media relinking.
//!
//! Everything here is deterministic and plain-language: failures return a
//! [`opencut_core::error::CoreError`] with a `next_step`, never a panic or a
//! silent fallback.

pub mod autosave;
pub mod format;
pub mod media_index;
pub mod migrate;
pub mod recovery;
pub mod validate;

pub use autosave::AutosaveManager;
pub use format::{read_project, write_project_atomic, FORMAT_VERSION, MAGIC, MAGIC_LEN};
pub use media_index::{
    CHUNK_BYTES, fingerprint, index_roots, relink, relink_report, MediaEntry, MediaIndex,
    RelinkMatch, RelinkResult,
};
pub use migrate::migrate;
pub use recovery::{JournalEntry, RecoveryJournal};
pub use validate::validate;

/// Shared plain-language error builders used across this crate.
pub(crate) mod errors {
    use opencut_core::error::{CoreError, ErrorCode};
    use std::path::Path;

    pub(crate) fn err(
        code: ErrorCode,
        message: impl Into<String>,
        next_step: impl Into<String>,
    ) -> CoreError {
        CoreError::new(code, message, next_step)
    }

    pub(crate) fn io_err(
        err: std::io::Error,
        path: &Path,
        action: &str,
        next_step: &str,
    ) -> CoreError {
        CoreError::with_detail(
            ErrorCode::Io,
            format!("Could not {} \"{}\": {}.", action, path.display(), err),
            next_step,
            err.to_string(),
        )
    }

    pub(crate) fn invalid(message: impl Into<String>) -> CoreError {
        err(
            ErrorCode::InvalidInput,
            message,
            "Check the project data, restore a backup (.bak1, .bak2 or .bak3), and try again.",
        )
    }

    pub(crate) fn corrupt(
        message: impl Into<String>,
        next_step: impl Into<String>,
    ) -> CoreError {
        err(ErrorCode::InvalidInput, message, next_step)
    }
}
