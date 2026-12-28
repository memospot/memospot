# Memospot

Memospot is a desktop app that runs Memos locally and presents it in its own window.

## Language

**Managed Memos server**:
The local Memos server that Memospot runs as its own child process, in contrast to a remote server it connects to. Memospot owns starting it, recovering a leftover instance after an unclean exit, and stopping it cleanly when the app exits.
_Avoid_: managed process, memos_process, sidecar child

**User path**:
A filesystem location configured by the user for Memos or Memospot: the Memos data directory, the Memos binary path, the Memos working directory, or the backups directory.
_Avoid_: custom path, configured path string

**Paired backup**:
A matched set of the Memos database, the server binary that ran against it, and its version, captured together so the three can be restored as one consistent server state. Every server update captures one before swapping binaries.
_Avoid_: database backup (when the binary travels with it), snapshot file

**Safety paired backup**:
A paired backup taken automatically immediately before a backup-manager restore commits, so the pre-restore state can be returned to if the restore fails or crashes. It is an ordinary paired backup with a safety role, journaled as the install journal's safety backup.
_Avoid_: undo backup, pre-restore snapshot (use safety paired backup)

**Pre-migration database backup**:
A database-only archive (the database plus any WAL/SHM siblings) written before database migrations run. It carries no server binary and no recorded database path, so restoring it changes only the database.
_Avoid_: database snapshot, db backup file

**Backup manager**:
The dedicated screen for browsing paired and pre-migration database backups, creating paired backups on demand, restoring either kind, and deleting backups that are no longer needed.
_Avoid_: backup browser, backup settings page

**Server-updater override**:
The Memos server binary (and its sibling frontend tree, when the download carried one) installed under the Memospot data directory by the built-in updater. A usable override takes precedence over the bundled binary, so updates never modify the bundled files and survive app updates.
_Avoid_: custom binary (reserved for the configured binary path), installed binary

**Bundled version**:
The Memos version bundled with the running Memospot release, recorded in the shipped build at build time. The bound server can drift ahead of or behind it while a server-updater override or a custom binary path is in use; showing the pair makes that drift visible without changing which binary runs.
_Avoid_: shipped version (ambiguous with the Memospot version)

**Adopting the bundled server**:
Removing the server-updater override so the bundled binary serves again, guarded by the same paired backup, journal, and health gate as an install. It never happens silently on an app update: while an override is bound, an app update alone never replaces it with the bundled binary.
_Avoid_: reverting, resetting to bundled

**Install journal**:
The durable record an update writes under the Memospot data directory before each commit step, naming the paired backup, the target version, and the recorded paths. A backup-manager restore writes one too, additionally naming its safety paired backup so crash recovery can fall back to it. After a crash it is the evidence startup needs to refuse serving an unconfirmed binary.
_Avoid_: transaction log, update state file

**Recovery-required**:
The state after a crash mid-commit, or a failed rollback that could not restore service, where startup has deliberately not spawned a server. Only the updater screen's recovery retry, which restores the paired backup, clears it.
_Avoid_: broken state, failed startup
