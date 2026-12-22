//! Dedicated backup manager behind the `backup-manager`
//! window: a unified listing over paired and pre-migration
//! backups, manual paired creation, undoable paired restore
//! via an automatic safety pair, database-only restore, and
//! guarded deletion. Whole-server legs are shared with the
//! server updater through `crate::whole_server`.

pub(crate) mod commands;
pub(crate) mod dto;
pub(crate) mod listing;
pub(crate) mod operations;
pub(crate) mod session;
