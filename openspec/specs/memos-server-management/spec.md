# memos-server-management Specification

## Purpose

Run the managed local Memos server, keep it clean across restarts, gate loading on API readiness, update the server binary in place from the built-in updater screen with paired backups and journal crash recovery, and manage paired and database-only backups from a dedicated backup manager screen.

## Requirements

### Requirement: Spawn Managed Memos Server

When running in standalone mode (no remote server configured) with a usable resolved Memos server binary, the system SHALL spawn that binary as a child process (see runtime-configuration).

#### Scenario: App launch

- **WHEN** Memospot is launched with a usable resolved Memos server binary
- **THEN** it starts the Memos binary with appropriate environment variables and working directory

#### Scenario: Padded working directory

- **WHEN** the configured Memos working directory has leading or trailing whitespace and contains the Memos `dist` directory
- **THEN** the managed server starts in that working directory with the surrounding whitespace trimmed

#### Scenario: Spawn attempts fail

- **WHEN** the managed server binary fails to spawn after the retry attempts
- **THEN** no managed Memos server is running
- **AND** startup remains active in a recoverable spawn-failure state (see Check API Readiness)

#### Scenario: Unusable configured binary path

- **WHEN** startup enters the invalid-binary state (see runtime-configuration)
- **THEN** no managed Memos server is spawned

#### Scenario: Shutdown requested before spawn completes

- **WHEN** shutdown begins while the server spawn is in flight
- **THEN** shutdown waits for startup to finish, then stops the server
- **AND** no managed server is left running after shutdown

#### Scenario: Shutdown requested during database migration

- **WHEN** shutdown begins while the startup database migration is in flight
- **THEN** shutdown waits for migration and the ensuing spawn to finish, then stops the server
- **AND** the process does not exit before migration finishes

### Requirement: Graceful Server Shutdown

The system SHALL stop managed Memos processes during app shutdown.

#### Scenario: App exits

- **WHEN** Memospot exits
- **THEN** it terminates child processes for the managed Memos server
- **AND** checkpoints SQLite WAL state and removes the PID file when possible

#### Scenario: Repeated shutdown requests

- **WHEN** shutdown is triggered more than once, concurrently or in sequence
- **THEN** the stop sequence runs exactly once
- **AND** later requests return after the first run finishes

#### Scenario: Interrupted shutdown

- **WHEN** a stop is cancelled or panics before finishing its sequence
- **THEN** a later stop runs the sequence to completion instead of waiting forever

#### Scenario: Interrupted shutdown of a spawned server

- **WHEN** a stop that signalled termination to a server this run spawned is cancelled or panics while its termination outcome was still in flight or unverified, no earlier stop has been interrupted after termination was dispatched since that spawn, and the stop does not finish
- **THEN** a later start spawns a new managed Memos server instead of doing nothing (see Spawn Managed Memos Server)
- **AND** a later stop still checkpoints SQLite WAL state and removes the PID file when the server does not survive that stop

#### Scenario: Interrupted shutdown after termination resolved

- **WHEN** a stop is cancelled or panics after termination of a recorded process resolved without a surviving server, or with no PID record, but before the stop finishes
- **THEN** a later start spawns a new managed Memos server instead of doing nothing (see Spawn Managed Memos Server)
- **AND** a later stop still checkpoints SQLite WAL state and removes the PID file when the server does not survive that stop

#### Scenario: Interrupted shutdown while terminating a recorded server

- **WHEN** a stop is cancelled or panics after termination was dispatched to a recorded Memos server while its outcome is still in flight or unobserved or unverified, other than the first stop interrupted after termination was dispatched since this run spawned that server
- **THEN** a later start does not spawn a second managed Memos server (see Kill Orphaned Processes)
- **AND** a later stop retries termination (see Interrupted shutdown)

#### Scenario: Server survives shutdown termination

- **WHEN** Memospot exits and the managed Memos server is still running after the termination attempt
- **THEN** shutdown does not wait on a SQLite checkpoint against the database the surviving server holds open
- **AND** the PID file is left in place so the next launch can recover or block on that server (see Kill Orphaned Processes)

#### Scenario: Retry stop ends with an unverified recorded server

- **WHEN** Memospot exits and a retry stop that was claimed after an earlier interrupted stop blocked startup ends with the recorded server's termination unverified
- **THEN** the checkpoint still runs
- **AND** the PID file is left in place so the next launch can recover or block on that server (see Kill Orphaned Processes)

### Requirement: Hot Restart of the Managed Server

The system SHALL restart the managed Memos server in place, without restarting Memospot, when the user confirms the restart action in settings or when a saved server-start change qualifies for hot apply (see configuration-state). A restart SHALL be refused while another whole-server operation is running or while journal recovery is required, and SHALL be unavailable with a stated reason while the resolved target is remote.

#### Scenario: Manual restart

- **WHEN** the user confirms the restart action in the Memos settings section
- **THEN** the managed server stops and starts again with the saved settings, Memospot keeps running, and main windows reconnect (see webview-integration)

#### Scenario: Save-triggered hot apply

- **WHEN** a save qualifies for hot apply (see configuration-state)
- **THEN** the managed server restarts in place with the new settings and no app restart, and the save outcome reports the restart result

#### Scenario: Invalid new configuration leaves the old server running

- **WHEN** the saved server settings cannot be resolved, such as an unusable binary path or an unusable data directory
- **THEN** the error is reported and the previously running server keeps serving untouched

#### Scenario: Failed start rolls back to the old configuration

- **WHEN** the new server fails to start or never becomes ready after the old server stopped
- **THEN** the previous configuration is restored and serving again, the failure is reported, and the saved configuration is kept with a restart still reported as required

#### Scenario: Restartable stop completion

- **WHEN** the server is stopped for an in-place restart rather than at app shutdown
- **THEN** a later start spawns a fresh managed server instead of doing nothing, while the shutdown stop remains terminal

#### Scenario: Port probe would switch the target to remote

- **WHEN** the probed port differs from the saved port and the configured remote URL matches the managed localhost address only at the saved port
- **THEN** the restart fails and the previous configuration is restored instead of silently switching to a remote target

#### Scenario: Spawn failure is cleared and the Help menu refreshes

- **WHEN** the server restarts successfully after an earlier spawn failure
- **THEN** the loader no longer reports the earlier spawn failure, and the Help menu shows the version of the now-running server

### Requirement: Kill Orphaned Processes

The system SHALL ensure no second managed Memos server is spawned on a database while an orphaned Memos server from a previous unclean shutdown is verified to still run on it (see Verify Managed Server Process Identity).

#### Scenario: Orphaned server still matches its recorded identity

- **WHEN** Memospot starts and detects an existing PID file for a Memos server
- **AND** the live process holding the recorded PID matches the recorded identity (see Verify Managed Server Process Identity)
- **THEN** it terminates that process before spawning a new server, whether or not the orphan answers on the previous port

#### Scenario: Verified orphan cannot be terminated

- **WHEN** Memospot starts and the live process matching the recorded identity is still running after the termination attempt
- **AND** the resolved server target is the managed local server
- **THEN** startup aborts with a dialog naming the previous port, the PID, the executable, and the configuration file path
- **AND** no second server is spawned
- **AND** the PID file and the configuration file are left untouched

#### Scenario: Recorded process is gone or not the recorded server

- **WHEN** Memospot starts and the recorded PID is not running, or the live process holding it does not match the recorded identity (see Verify Managed Server Process Identity)
- **THEN** startup continues and that process is left running
- **AND** a server answering on the previous port alone never aborts startup

#### Scenario: Unmanaged responder on the previous port

- **WHEN** Memospot starts and the recorded PID is not running, or the live process holding it does not match the recorded identity (see Verify Managed Server Process Identity)
- **AND** a Memos server answers on the previous port
- **AND** the resolved server target is the managed local server
- **THEN** startup continues on a new port
- **AND** a non-blocking warning names the previous and new ports

#### Scenario: Unterminable orphan with a remote target

- **WHEN** Memospot starts with a verified orphan that cannot be terminated
- **AND** the resolved server target is a remote server
- **THEN** startup continues in remote mode and no local server is spawned

### Requirement: Verify Managed Server Process Identity

The system SHALL record an identity and executable for the managed Memos server when it spawns, and SHALL terminate a previously recorded process only while the live process holding the recorded PID still matches that identity.

#### Scenario: Recorded process still matches

- **WHEN** shutdown or recovery resolves a previously recorded process
- **AND** the live process holding the recorded PID matches the recorded identity
- **THEN** it is terminated

#### Scenario: Recorded PID was reused

- **WHEN** shutdown or recovery resolves a previously recorded process
- **AND** the recorded PID now belongs to a different process
- **THEN** that process is left running
- **AND** the mismatch is logged
- **AND** the remaining shutdown steps continue

#### Scenario: Record from an older version

- **WHEN** a previously recorded process carries no identity, whether recorded by an older version or not captured when it spawned
- **AND** the live process holding the recorded PID runs an executable carrying the managed server binary name, matching the executable recorded when it spawned, or matching the Memos binary path configured in the previous run's settings when no executable was recorded
- **THEN** it is terminated

#### Scenario: Older record, unrelated process

- **WHEN** a previously recorded process carries no identity
- **AND** the recorded PID now belongs to an unrelated process
- **THEN** that process is left running

### Requirement: Check API Readiness

For a valid resolved target, the system SHALL probe API readiness during startup and before loader redirect. Server target resolution is owned by desktop-client.

#### Scenario: Background readiness probe

- **WHEN** Memospot starts with a valid server target
- **THEN** it polls the Memos version endpoints in the background and stores the reported version when available

#### Scenario: Loader redirect gate

- **WHEN** the loader page is waiting to redirect to a valid runtime URL
- **THEN** it retries API ping checks against `/healthz`
- **AND** redirects only after a successful ping or shows an error state after retries are exhausted

#### Scenario: Invalid server target

- **WHEN** the resolved server target is invalid
- **THEN** the loader shows the invalid-URL state immediately without retries
- **AND** displays a safe redacted value or placeholder and a localized reason
- **AND** offers Settings and Restart
- **AND** no version is delivered

#### Scenario: Invalid local Memos binary

- **WHEN** startup enters the invalid-binary state for the managed local server (see runtime-configuration)
- **THEN** the loader shows the invalid-binary state immediately without retries
- **AND** displays the configured path and a localized hint
- **AND** offers Settings and Restart
- **AND** no version is delivered

#### Scenario: Spawn failure

- **WHEN** the managed server spawn fails (see Spawn Managed Memos Server)
- **THEN** the loader stops retrying and shows a spawn-failure state naming the binary path and full error detail
- **AND** offers Settings and Restart
- **AND** no version is delivered

#### Scenario: Malformed ping input

- **WHEN** a ping is requested with a malformed URL
- **THEN** it returns an error
- **AND** performs no request
- **AND** the application remains running

### Requirement: Built-in Server Update Installation

The system SHALL let the user install a selected Memos server release from the built-in updater screen without restarting Memospot and without modifying the bundled server binary. The new server SHALL replace the running managed server in place, installed under the Memospot data directory (see runtime-configuration for binary resolution precedence).

#### Scenario: Install a newer release in place

- **WHEN** the user installs a newer release from the updater screen
- **THEN** the managed server is replaced by the new version without restarting Memospot
- **AND** the updater screen reports the new version and the paired backup that was taken
- **AND** main windows reconnect to the new server (see webview-integration)

#### Scenario: Protected install location needs no elevation

- **WHEN** the bundled server binary sits where modifying it would require elevation
- **THEN** the update still completes without elevation
- **AND** the bundled binary is unchanged

#### Scenario: Broken override is surfaced

- **WHEN** an installed override binary exists but is not usable
- **THEN** startup ignores it and uses the bundled binary (see runtime-configuration)
- **AND** the updater screen surfaces the override as broken

#### Scenario: Install refused with a stated reason

- **WHEN** a remote server is configured or a custom binary path is set (see runtime-configuration)
- **THEN** install is unavailable and the screen states the reason
- **AND** the running server is untouched

### Requirement: Self-Managed Version Warning and Opt-In

The updater screen SHALL show a visible warning advising the user against managing the Memos version themselves. The controls that change the Memos version SHALL stay disabled until the user opts in through the opt-in switch in that warning. No setting SHALL be stored for the opt-in: it SHALL start on when the active Memos binary is already user-managed (an installed override or a custom binary path) and off when the bundled binary is active.

#### Scenario: Bundled binary starts opted out

- **WHEN** the updater screen opens while the bundled binary is the active Memos binary
- **THEN** the warning is visible with its switch off
- **AND** the controls that change the Memos version are disabled until the switch is turned on

#### Scenario: User-managed binary starts opted in

- **WHEN** the updater screen opens while an installed override or a custom binary path is the active Memos binary
- **THEN** the warning switch starts on and the controls are enabled, subject to the other stated refusals

#### Scenario: Opting back out disables the controls again

- **WHEN** the user turns the warning switch off
- **THEN** the controls that change the Memos version are disabled again
- **AND** recovery and any in-progress cancel or confirmation remain usable

### Requirement: Bundled Version Drift Indication

The updater screen SHALL show the bundled Memos version and a truthful relation statement for the bound server version. A relation SHALL be claimed only when both versions are known and the bound target is managed; other-source versions SHALL NOT be attributed to the bound binary. Bound-version retention across Memospot updates follows runtime-configuration resolution.

#### Scenario: Bundled version is shown

- **WHEN** the updater screen opens on a build made with a downloaded bundled binary
- **THEN** the bundled version is shown alongside the bound version and its origin
- **AND** on a build made without a downloaded bundled binary the bundled version is shown as unknown, never as an invented version

#### Scenario: Override behind the bundle

- **WHEN** the bound override version is older than the bundled version
- **THEN** the status pill states that a newer Memos is bundled than the running override and identifies the installed override as the running origin

#### Scenario: Override ahead of the bundle

- **WHEN** the bound override version is newer than the bundled version
- **THEN** the status pill states that a newer Memos is running than the bundled one and identifies the installed override as the running origin

#### Scenario: Override equal to the bundle

- **WHEN** the bound override version equals the bundled version
- **THEN** the screen states that the installed override matches the bundled version

#### Scenario: Custom binary path drift

- **WHEN** a custom binary path is configured and its running version is known
- **THEN** the status pill states how the custom binary version relates to the bundled version and identifies the custom binary path as the running origin
- **AND** install and adopt remain unavailable with the reason stated (see Built-in Server Update Installation and Adopt the Bundled Server)

#### Scenario: Bundled build diverging from the bound binary

- **WHEN** the bundled search resolved a binary whose reported version differs from the bundled version in this release
- **THEN** the screen states that the running binary differs from the bundled version, without attributing a custom install

#### Scenario: Unknown version claims no drift

- **WHEN** the bound version or the bundled version is unknown, or the bound target is remote or invalid
- **THEN** no relation between the versions is stated
- **AND** a leftover override record or a broken override's record SHALL NOT be presented as the bound version (see Built-in Server Update Installation)

### Requirement: Release Sources and Asset Matching

The system SHALL offer the Memospot builds and upstream Memos release sources plus a custom GitHub repository and, only while an installed override is the bound binary, the bundled version as a source option. The system SHALL validate custom source input inline and resolve the download asset by glob against the selected release's assets. Auto resolution SHALL walk ordered preset patterns and never select a build above the host CPU tier.

#### Scenario: Bundled source option presents adopt

- **WHEN** the user selects the bundled source option
- **THEN** no release rows are displayed
- **AND** the adopt action is presented instead of the install action (see Adopt the Bundled Server)

#### Scenario: Zero glob matches list available assets

- **WHEN** no asset matches the active glob
- **THEN** installing is blocked and every available asset is listed with its size

#### Scenario: Multiple glob matches require a pick

- **WHEN** several assets match the active glob
- **THEN** installing is blocked until the user picks one of the matching assets by name and size

#### Scenario: Auto resolution stays within the CPU tier

- **WHEN** auto resolution runs on a CPU without AVX2 support
- **THEN** the selected asset is never the AVX2-tier build

#### Scenario: Custom asset pattern switch gates the glob

- **WHEN** the custom asset pattern switch is off
- **THEN** the glob input is disabled and auto resolution applies
- **WHEN** the user turns the switch on
- **THEN** the glob input is enabled for editing
- **WHEN** the user turns the switch off again after entering a pattern
- **THEN** the stored glob override is cleared and auto resolution applies again

#### Scenario: Invalid custom source errors inline

- **WHEN** the custom source input is not a valid owner/repo slug or github.com URL
- **THEN** an inline error is shown and no releases are requested

#### Scenario: Rate-limited listing names the budget

- **WHEN** a release listing is rate-limited by GitHub
- **THEN** the failure names the remaining requests and the reset time instead of a bare error

#### Scenario: Release listing served from cache for five minutes

- **WHEN** the user revisits a source whose listing was fetched within the previous five minutes, including after reopening the updater window
- **THEN** the cached releases are displayed without requesting GitHub again
- **WHEN** the cached listing is older than five minutes
- **THEN** the next visit requests a fresh listing

#### Scenario: Pre-releases hidden until shown

- **WHEN** releases load and the user has not shown pre-releases
- **THEN** prerelease rows are not displayed
- **WHEN** the user turns the pre-release display on
- **THEN** the already loaded prerelease rows are displayed with their prerelease badge

#### Scenario: Release rows identify relative versions

- **WHEN** releases load
- **THEN** each displayed row shows its tag, publish date, and prerelease or current-version badge where applicable
- **AND** newer/older labels appear only when both the release tag and the running version parse

### Requirement: Checksum Verification or Explicit Confirmation

The system SHALL verify the downloaded asset against the release checksum file before the running server is stopped. When no usable checksum entry exists, the install SHALL pause for explicit user confirmation instead of proceeding silently.

#### Scenario: Matching checksum proceeds

- **WHEN** the downloaded asset hash matches the release checksum entry
- **THEN** the install continues without asking

#### Scenario: Checksum mismatch aborts before the stop

- **WHEN** the downloaded asset hash differs from the release checksum entry
- **THEN** the update aborts, the running server keeps serving, and staged files are removed

#### Scenario: Missing checksum pauses for confirmation

- **WHEN** the release carries no usable checksum entry for the asset
- **THEN** the install pauses with a warning and proceeds only after explicit confirmation
- **AND** cancelling the pause leaves the running server untouched

### Requirement: Mandatory Paired Backup Before Swap

Every committed update SHALL first capture a paired backup of the current database, previous binary, and stored current version. A backup that cannot be created SHALL abort the update before anything is swapped.

#### Scenario: Backup precedes the swap

- **WHEN** an install commits
- **THEN** a restorable paired backup of the pre-update database and binary exists before the new binary serves

#### Scenario: Backup failure restarts the previous server

- **WHEN** the paired backup cannot be created
- **THEN** nothing is swapped and the previous server is serving again

### Requirement: Hot-Swap Progress and Phase-Aware Cancel

The updater screen SHALL show operation progress (phase and download counters) while an install or adopt runs. Cancelling SHALL take effect at phase boundaries: before the commit point the old server stays untouched, and after it the previous pair is restored.

#### Scenario: Progress is visible during download

- **WHEN** an install is downloading
- **THEN** received and total bytes are shown in a progress display

#### Scenario: Cancel during download leaves the old server untouched

- **WHEN** the user cancels during download or extraction
- **THEN** the previous server keeps serving and no backup or swap occurred

#### Scenario: Cancel after the commit point restores the previous pair

- **WHEN** the user cancels while the new server starts or is health-checked
- **THEN** the previous pair is restored and serving when the operation ends

#### Scenario: Quitting during an install

- **WHEN** the user quits the app during an install
- **THEN** shutdown signals the session first, the commit completes or rolls back under the operation lock without waiting out a readiness budget, and exit then finishes
- **AND** the next launch either serves the previous version or requires recovery with the journal retained (see Journal Crash Recovery)

#### Scenario: Cancel during an adopt after the removal restores the previous pair

- **WHEN** the user cancels an adopt while the bundled server starts or is health-checked
- **THEN** the previous pair is restored and serving when the operation ends

#### Scenario: Quitting during an adopt

- **WHEN** the user quits the app during an adopt
- **THEN** shutdown signals the session first and the adopt completes or rolls back under the operation lock
- **AND** the next launch either serves the bundled version, serves the restored previous version, or requires recovery with the journal retained (see Journal Crash Recovery)

### Requirement: Automatic Rollback on Failed Health Check

When the new server fails its readiness check after the swap, the system SHALL automatically restore the paired backup and serve the previous version again, reporting that data written after the backup was taken may be lost.

#### Scenario: Failed health check restores the previous pair

- **WHEN** the new server never becomes ready or reports a mismatched version
- **THEN** the previous binary and database are restored and serving
- **AND** the outcome reports the rollback and the possible loss of post-backup data

#### Scenario: Unstoppable new server stays in recovery-required

- **WHEN** the new server cannot be stopped reliably during rollback
- **THEN** the operation ends in a critical recovery-required state instead of reporting success

### Requirement: Manual Rollback with Data-Loss Warning

The system SHALL let the user roll back to the latest paired backup only after an explicit data-loss confirmation, restoring that exact pair.

#### Scenario: Confirmed rollback restores the pair

- **WHEN** the user confirms the data-loss warning and rolls back
- **THEN** the paired database and binary are restored and serving
- **AND** data written after the backup was taken is gone

#### Scenario: Declined rollback changes nothing

- **WHEN** the user dismisses the data-loss warning
- **THEN** the running server is untouched

#### Scenario: Blocked rollback states its reason

- **WHEN** rollback is requested with a remote target, a custom binary path, a newer backup than the confirmed one, or a drifted database path
- **THEN** rollback refuses before stopping anything and names both paths on drift where applicable

### Requirement: Adopt the Bundled Server

The system SHALL let a user with an executable installed override adopt the bundled Memos version in place, without downloading, under the same commit safety as Built-in Server Update Installation: paired backup first, durable journal, readiness and version gate, and previous-pair restore on post-removal failure with possible post-backup data loss stated. Confirmations follow Prerelease and Downgrade Confirmation.

#### Scenario: Adopt a bundled version ahead of the override

- **WHEN** the user confirms adopting a bundled version newer than the installed override
- **THEN** the managed server is replaced by the bundled version without restarting Memospot
- **AND** a paired backup spanning the previous version to the bundled version exists
- **AND** the override tree is gone, so later bundled updates are no longer shadowed
- **AND** main windows reconnect to the new server (see webview-integration)

#### Scenario: Adopt a bundled version equal to the override

- **WHEN** the user confirms adopting while the override already matches the bundled version
- **THEN** the bundled server serves the same version afterwards and the redundant override tree is gone

#### Scenario: Adopt in demo mode

- **WHEN** the user confirms adopting while demo mode is on
- **THEN** the confirmation states that the demo database will be recreated
- **AND** the server afterwards serves demo data on the bundled version, with the paired backup taken as usual

#### Scenario: Adopt with no server running

- **WHEN** the user confirms adopting while no managed server is running
- **THEN** the stopped pair is backed up, the override is removed, and the bundled server is serving when the operation ends

#### Scenario: Adopt refused when either version is unknown

- **WHEN** the current version or the bundled version is unknown
- **THEN** adopt refuses with the reason stated and the override and database stay untouched

#### Scenario: Adopt refused for a non-override bound server

- **WHEN** the bound binary is the bundled binary, a custom binary path binary, or a broken override that already falls through to the bundled binary
- **THEN** adopt is unavailable and the running server is untouched
- **AND** the broken-override warning remains the only cleanup indication (see Built-in Server Update Installation)

#### Scenario: Adopt refused with a stated reason

- **WHEN** a remote server is configured, a custom binary path is set, recovery is required, another server operation is running, or the resolved bundled binary cannot be found or executed
- **THEN** adopt refuses before stopping anything and states the reason

#### Scenario: Changed versions refuse a stale confirmation

- **WHEN** the current or bundled version differs from the versions the user confirmed
- **THEN** adopt refuses asking for the versions to be reviewed again, before anything stops

#### Scenario: Failed adopt restores the previous pair

- **WHEN** the bundled server never becomes ready or reports a mismatched version after the override was removed
- **THEN** the previous binary, database, and dist are restored and serving
- **AND** the outcome reports the rollback and the possible loss of post-backup data

#### Scenario: Healthy adopt with an undeletable journal needs recovery

- **WHEN** the bundled server passes its gate but the install journal cannot be deleted
- **THEN** the operation ends in the recovery-required state with the journal retained
- **AND** the next launch requires recovery instead of silently discarding the adopted writes

### Requirement: Journal Crash Recovery

An install journal SHALL record each commit phase durably before the mutation it guards. After a crash mid-commit, startup SHALL NOT spawn an unconfirmed binary or loop a fatal dialog; instead the updater screen SHALL offer recovery that restores the paired backup.

#### Scenario: Crash before the swap needs no restore

- **WHEN** the app is killed after the backup but before any swap mutation
- **THEN** the next launch serves the previous version without a recovery action

#### Scenario: Crash after the swap recovers on the banner retry

- **WHEN** the app is killed after the new binary was swapped in
- **THEN** the next launch starts no server and shows recovery-required instead of a fatal dialog
- **AND** completing the recovery retry restores the previous pair and serves it

#### Scenario: Crash after an adopt removed the override recovers the previous pair

- **WHEN** the app is killed after an adopt removed the override tree but before the operation committed
- **THEN** the next launch starts no server and shows recovery-required instead of falling through to an unconfirmed bundled start against the unproven database
- **AND** completing the recovery retry restores the pre-adopt pair into the override tree and serves it

#### Scenario: Operations stay refused until recovery completes

- **WHEN** recovery is required
- **THEN** install, adopt, manual rollback, hot restart (see Hot Restart of the Managed Server), backup creation, backup restore, and backup deletion are refused with the reason stated
- **AND** backup listing and per-entry verification remain available
- **AND** only the recovery retry proceeds among server-mutating operations

#### Scenario: Crash mid-restore falls back to the safety backup

- **WHEN** the app is killed during a backup-manager restore and the journal's target backup no longer verifies
- **THEN** the recovery retry restores the safety backup recorded in the journal instead of staying recovery-required on the target

#### Scenario: Both restore pairs unusable stays in recovery-required

- **WHEN** neither the journal's target backup nor its safety backup verifies
- **THEN** recovery refuses naming both backups and their failures, no journal is rewritten, and recovery-required remains until the artifacts are repaired or replaced

#### Scenario: Unverifiable newest backup is skipped without binding

- **WHEN** no readable journal names a pair and the newest restorable backup's artifacts no longer verify
- **THEN** recovery restores the newest backup whose artifacts verify instead, naming the skipped backups in the session log
- **AND** when no backup verifies, recovery refuses without writing a journal, so a retry after the artifacts are repaired can still proceed

### Requirement: Prerelease and Downgrade Confirmation

Selecting a prerelease, installing an older version than the running one, or adopting a bundled prerelease or an older bundled version SHALL require explicit user confirmation before the operation starts. An adopt downgrade confirmation SHALL state that the database may have been migrated forward by the newer override.

#### Scenario: Prerelease selection asks first

- **WHEN** the user installs a prerelease release
- **THEN** a confirmation naming the tag is required before anything downloads

#### Scenario: Downgrade asks first

- **WHEN** the user installs a release older than the running version
- **THEN** a downgrade confirmation is required before anything downloads

#### Scenario: Adopting an older bundled version asks first

- **WHEN** the user adopts a bundled version older than the running override version
- **THEN** a downgrade confirmation naming both versions and the possible forward-migrated database is required before anything stops

#### Scenario: Adopting a prerelease bundled version asks first

- **WHEN** the user adopts a bundled version that is a prerelease
- **THEN** a confirmation naming the bundled tag is required before anything stops

### Requirement: Backup Manager Listing and Verification

The system SHALL present paired backups and pre-migration database backups in one newest-first list, including entries that cannot be restored, and SHALL verify an individual backup on request without stopping the server.

#### Scenario: Paired backups are stored compressed

- **WHEN** a paired backup is created by any path (update, manual creation, or restore safety capture)
- **THEN** its binary, database, and dist artifacts are stored compressed on disk with no uncompressed copies beside the manifest
- **AND** its listed size is the stored compressed size
- **AND** verification and restore reproduce the exact captured bytes

#### Scenario: Paired backups list with their detail

- **WHEN** the user opens the backup manager
- **THEN** each paired backup shows its creation time, the versions it spans, its database mode, and its size

#### Scenario: Corrupt paired entries surface with their reason

- **WHEN** a paired backup's manifest is missing or unreadable
- **THEN** it still appears in the list as a corrupt, unrestorable entry naming the reason

#### Scenario: Newer-format backups list as unrestorable

- **WHEN** a paired backup was written in a backup format newer than this app supports
- **THEN** it appears as unrestorable with that reason stated

#### Scenario: Pre-migration backups list beside paired ones

- **WHEN** pre-migration database backups exist in the backups directory
- **THEN** they appear in the same newest-first list with their timestamp and size

#### Scenario: Incomplete backups never appear

- **WHEN** a backup creation was interrupted before it completed
- **THEN** no entry for it appears in the list

#### Scenario: Verification reports one entry without stopping the server

- **WHEN** the user verifies a paired backup or a pre-migration archive
- **THEN** the result reports that entry's hash or archive integrity and the running server keeps serving untouched
- **AND** a later restore still re-verifies, so damage introduced after verification refuses that restore

#### Scenario: Listing and verification work in remote mode

- **WHEN** a remote server is configured
- **THEN** the backup list and per-entry verification remain available while creation, restore, and deletion state their refusal

### Requirement: Manual Paired Backup Creation

The system SHALL let the user create a paired backup of the current database, binary, and stored version on demand, without restarting Memospot.

#### Scenario: Creating from a running server restarts it afterwards

- **WHEN** the user creates a backup while the managed server is running
- **THEN** a restorable paired backup of the current pair exists afterwards and the server is serving the same version and data again

#### Scenario: Creating from a stopped server leaves it stopped

- **WHEN** the user creates a backup while no managed server is running
- **THEN** the paired backup exists afterwards and no managed server is running

#### Scenario: Cancelling after the stop still finishes the backup

- **WHEN** the user cancels a creation after the server has stopped for it
- **THEN** the backup still completes and a previously running server serves again afterwards

#### Scenario: Creation refused with a stated reason

- **WHEN** a remote server is configured, recovery is required (see Journal Crash Recovery), or another server operation is already running
- **THEN** creation is refused naming the reason and no backup appears

#### Scenario: Creation in demo mode keeps the backup file

- **WHEN** the user creates a backup in demo mode
- **THEN** the backup file persists on disk for later use subject to the restore drift gate, while the demo database itself is removed at the next demo start

### Requirement: Undoable Paired Restore

The system SHALL restore a chosen paired backup (exact binary, database, and dist tree) only after explicit confirmation, and SHALL first capture a safety paired backup of the current state so the restore can be undone.

#### Scenario: Confirmed restore serves the exact pair

- **WHEN** the user confirms restoring a paired backup
- **THEN** the server serves that backup's version and database, data written after the backup was taken is gone, and the safety backup of the pre-restore state appears in the list

#### Scenario: The safety backup undoes a restore

- **WHEN** the user restores the safety backup taken by an earlier restore
- **THEN** the pre-restore version and database serve again

#### Scenario: Restore refusals happen before anything stops

- **WHEN** the backup's recorded database path differs from the current database path, a custom binary path is configured, recovery is required (see Journal Crash Recovery), another server operation is running, or the target backup fails verification
- **THEN** the restore is refused before the server stops, naming the reason (and both paths on drift), and the running server keeps serving the current data untouched

#### Scenario: Confirmation states what will be lost

- **WHEN** the user is asked to confirm a paired restore
- **THEN** the confirmation names the backup's versions and timestamp and states that data written after the backup was taken will be lost

#### Scenario: Demo paired restore applies only the binary tier

- **WHEN** the user confirms a paired restore in demo mode
- **THEN** the confirmation states that the restored database is removed by the demo purge at start so only the restored binary tier applies, and the server afterwards serves demo data on the restored binary's version

#### Scenario: Failed start returns to the safety pair

- **WHEN** the restored server fails to become ready after a paired restore
- **THEN** the safety pair is restored and serving and the outcome reports the safety backup

#### Scenario: Cancelling a restore after the stop returns to safety

- **WHEN** the user cancels a paired restore after the server has stopped but before the target pair is installed
- **THEN** the safety backup is taken, the journal is deleted when one was written, and the previous state is serving again when a server was running before

#### Scenario: Cancelling during restore or health check funnels to safety

- **WHEN** the user cancels a paired restore while the target pair is being installed or its server is being health-checked
- **THEN** the operation ends with the safety pair restored and serving

### Requirement: Database-Only Restore

The system SHALL restore a pre-migration archive's database set (main file plus its WAL when present) without changing the server binary, under the same pre-stop refusal discipline as paired restore (see Undoable Paired Restore) except that no source-path drift check is possible. Database-only restore SHALL be refused in demo mode.

#### Scenario: Validated database set installs alone

- **WHEN** the user confirms restoring a pre-migration backup whose archive holds one database file and its same-stem WAL and SHM siblings
- **THEN** the server afterwards serves that database (including data carried only in the backup's WAL), the binary version is unchanged, and a safety backup of the pre-restore state exists

#### Scenario: Stale sidecars never replay over the restored database

- **WHEN** a database-only restore succeeds and the backup carried no WAL
- **THEN** the previous WAL and SHM are gone and data that existed only in them does not reappear after the restart

#### Scenario: Archive shape and integrity gates abort untouched

- **WHEN** a pre-migration archive holds entries other than one same-stem database set, or its database fails sequential integrity checking
- **THEN** the restore is refused before the server stops and the current database is byte-identical afterwards

#### Scenario: Demo mode refuses database-only restore

- **WHEN** the user attempts a database-only restore in demo mode
- **THEN** the restore is refused with that reason stated and the demo database is untouched

#### Scenario: Mode mismatch warns in the confirmation

- **WHEN** the archive's database file mode differs from the current database mode
- **THEN** the confirmation warns naming both database files, states that the restore is database-only, shows the current server version, and names the backup timestamp

#### Scenario: Failure returns the full pre-restore state

- **WHEN** the restored database fails to start or become ready
- **THEN** the full safety pair is restored and serving through the same rollback path as a failed paired restore, and the outcome states that the binary was restored too, unlike a successful database-only restore

### Requirement: Backup Deletion

The system SHALL let the user delete paired, corrupt, and pre-migration backups after confirmation, and SHALL never delete a backup the install journal may still need.

#### Scenario: Confirmed deletion removes the entry

- **WHEN** the user confirms deletion
- **THEN** the confirmation names the backup's kind, version or timestamp, and size, and afterwards the backup and its files are gone

#### Scenario: Journal-referenced backups cannot be deleted

- **WHEN** the install journal names a backup as its restore target or its safety pair
- **THEN** deletion of that backup is refused naming the journal as the reason

#### Scenario: Deletion refused while recovery is required or an operation runs

- **WHEN** recovery is required (see Journal Crash Recovery), a remote server is configured, or a backup or server operation is already running
- **THEN** every deletion is refused with the reason stated and no backup is removed

#### Scenario: No automatic pruning

- **WHEN** the app restarts or time passes with old backups present
- **THEN** every backup remains listed until the user deletes it
