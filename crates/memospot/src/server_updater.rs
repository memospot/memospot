//! Built-in Memos server updater.
//!
//! Deep module cluster behind the `server-updater` window: pure
//! release/asset logic, the GitHub system seam, staging download
//! and extraction, the durable install journal, the backend
//! session, shared commit/rollback legs, and the install and
//! recovery orchestrators wired to commands.

pub(crate) mod adopt;
pub(crate) mod archive;
pub(crate) mod commands;
pub(crate) mod commit;
pub(crate) mod download;
pub(crate) mod github;
pub(crate) mod install;
pub(crate) mod journal;
pub(crate) mod recovery;
pub(crate) mod release;
pub(crate) mod session;

#[cfg(test)]
pub(crate) mod test_support;

pub(crate) use journal::updater_paths;
