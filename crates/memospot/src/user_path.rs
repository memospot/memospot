//! Policy for configured User paths.
//!
//! Owns the blank and dot default rules, resolution, and validation for the
//! four User path kinds defined in the glossary. Callers map typed outcomes
//! to their own failure presentation and keep directory preparation.

use crate::paths::{PathEnv, PathResolver, SystemPathEnv};
use std::path::{Path, PathBuf};

/// Outcome of resolving the Memos data directory.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum MemosDataOutcome {
    /// The configured value selected the default Memospot data directory.
    Default(PathBuf),
    /// The configured value resolved to an existing directory.
    Resolved(PathBuf),
    /// The configured value resolved but is not an existing directory.
    Invalid(PathBuf),
}

/// Outcome of resolving the configured Memos binary path.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum MemosBinaryOutcome {
    /// No value is configured; the caller searches fallback locations.
    Unset,
    /// Resolution failed; carries the trimmed configured value.
    Unresolved(String),
    /// The resolved path is not an executable file.
    Unusable(PathBuf),
    /// The resolved path is an executable file.
    Resolved(PathBuf),
}

/// Outcome of resolving the configured Memos working directory.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum MemosWorkingDirOutcome {
    /// No usable value is configured; the caller searches fallback locations.
    Unset,
    /// The configured value resolved to an existing directory.
    Resolved(PathBuf),
    /// The configured value resolved but is not an existing directory.
    Unusable(PathBuf),
}

/// Outcome of resolving the backups directory.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum BackupsDirOutcome {
    /// The configured value selected the default backups directory.
    Default(PathBuf),
    /// The configured value resolved.
    Resolved(PathBuf),
}

/// Resolves configured User paths from an injected environment.
pub(crate) struct UserPaths<E: PathEnv> {
    memospot_data: PathBuf,
    resolver: PathResolver<E>,
}

impl UserPaths<SystemPathEnv> {
    /// Build a resolver over the real environment.
    pub(crate) fn from_env(memospot_data: PathBuf) -> Self {
        Self::new(memospot_data, PathResolver::from_env())
    }
}

impl<E: PathEnv> UserPaths<E> {
    /// Build a resolver over a supplied environment adapter.
    pub(crate) fn new(memospot_data: PathBuf, resolver: PathResolver<E>) -> Self {
        Self {
            memospot_data,
            resolver,
        }
    }

    /// Resolve the Memos data directory.
    ///
    /// A blank value, a dot, or a resolution failure selects the Memospot data
    /// directory. A resolved value must be an existing directory.
    pub(crate) fn memos_data(&self, configured: Option<&str>) -> MemosDataOutcome {
        let trimmed = configured.map(str::trim).unwrap_or("");
        if trimmed.is_empty() || trimmed == "." {
            return MemosDataOutcome::Default(self.memospot_data.clone());
        }
        let Some(path) = self
            .resolver
            .resolve_user_path(Some(trimmed), "the Memos data directory")
        else {
            return MemosDataOutcome::Default(self.memospot_data.clone());
        };
        if path.is_dir() {
            MemosDataOutcome::Resolved(path)
        } else {
            MemosDataOutcome::Invalid(path)
        }
    }

    /// Resolve the configured Memos binary path.
    ///
    /// A blank value means the caller searches fallback locations; a resolved
    /// path must be an executable file. Resolution failure reports the trimmed
    /// configured value so callers can identify it.
    pub(crate) fn memos_binary(&self, configured: Option<&str>) -> MemosBinaryOutcome {
        let trimmed = configured.map(str::trim).unwrap_or("");
        if trimmed.is_empty() {
            return MemosBinaryOutcome::Unset;
        }
        let Some(path) = self
            .resolver
            .resolve_user_path(Some(trimmed), "the Memos binary path")
        else {
            return MemosBinaryOutcome::Unresolved(trimmed.to_string());
        };
        if is_executable_file(&path) {
            MemosBinaryOutcome::Resolved(path)
        } else {
            MemosBinaryOutcome::Unusable(path)
        }
    }

    /// Resolve the configured Memos working directory.
    ///
    /// A blank value or resolution failure leaves the caller's other working
    /// directory candidates in charge. A resolved value must be an existing
    /// directory to remain a candidate.
    pub(crate) fn memos_working_dir(&self, configured: Option<&str>) -> MemosWorkingDirOutcome {
        let trimmed = configured.map(str::trim).unwrap_or("");
        if trimmed.is_empty() {
            return MemosWorkingDirOutcome::Unset;
        }
        let Some(path) = self
            .resolver
            .resolve_user_path(Some(trimmed), "Memos working directory")
        else {
            return MemosWorkingDirOutcome::Unset;
        };
        if path.is_dir() {
            MemosWorkingDirOutcome::Resolved(path)
        } else {
            MemosWorkingDirOutcome::Unusable(path)
        }
    }

    /// Resolve the backups directory.
    ///
    /// A blank value, a dot, the legacy `backups` name, or a resolution
    /// failure selects the default directory under the Memospot data
    /// directory. The caller prepares the directory.
    pub(crate) fn backups_dir(&self, configured: Option<&str>) -> BackupsDirOutcome {
        let trimmed = configured.map(str::trim).unwrap_or("");
        let default = self.memospot_data.join("backups");
        if trimmed.is_empty() || trimmed == "." || trimmed == "backups" {
            return BackupsDirOutcome::Default(default);
        }
        match self
            .resolver
            .resolve_user_path(Some(trimmed), "the backup directory")
        {
            Some(path) => BackupsDirOutcome::Resolved(path),
            None => BackupsDirOutcome::Default(default),
        }
    }
}

/// Whether `path` is a regular file with executable permission bits on
/// platforms that expose them.
pub(crate) fn is_executable_file(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

#[cfg(test)]
mod tests;
