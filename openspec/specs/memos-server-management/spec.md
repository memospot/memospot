# memos-server-management Specification

## Purpose

Run the managed local Memos server, keep it clean across restarts, gate loading on API readiness, and update the server binary safely. The shell updater supports Linux, macOS, and Windows via Git Bash excluding Cygwin; the PowerShell updater supports Windows. The PowerShell updater suppresses download progress output because it can throttle downloads.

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

### Requirement: Default to Latest Version

Both updater scripts on their supported platforms SHALL download and install the latest stable release of the Memos server when executed without any arguments.

#### Scenario: Running scripts without arguments

- **WHEN** the user executes either updater script on its supported platform without passing a version argument
- **THEN** the script fetches the latest tag from the GitHub API and proceeds to install that version

### Requirement: Specific Version Installation

Both updater scripts on their supported platforms SHALL accept an optional command-line argument to explicitly specify the Memos version to install.

#### Scenario: Running scripts with a target version argument

- **WHEN** the user executes the script and explicitly provides a version string argument (e.g., `v0.25.0`)
- **THEN** the script downloads and installs that exact version rather than the latest version

### Requirement: Shell Argument Validation

The shell updater script SHALL reject more than one version argument and version tags containing characters outside letters, digits, `.`, `_`, and `-` without replacing server files.

#### Scenario: Too many arguments

- **WHEN** the user executes the shell script with more than one argument
- **THEN** the script reports an error, exits without replacing server files, and does not continue with download steps

#### Scenario: Invalid version tag

- **WHEN** the user executes the shell script with a version tag containing other characters
- **THEN** the script reports an invalid version tag error, exits without replacing server files, and does not continue with download steps

### Requirement: Server Binary and Database Backups

Both updater scripts on their supported platforms SHALL back up the existing server binary and database files before replacement.

#### Scenario: Updating an existing installation

- **WHEN** the script detects an existing Memos server binary or database file before extraction
- **THEN** the script creates timestamped backup archives in `server-updater-backups`
- **AND** database backups include `memos_prod.db` plus `-wal`/`-shm` files when present

### Requirement: Safe Execution for Truncated Copies

Both updater scripts on their supported platforms SHALL replace or delete no server files when executed directly from a truncated saved copy, whether the truncation lands on a line boundary or mid-line. Piped or streamed execution is outside this guarantee.

#### Scenario: Partially downloaded script

- **WHEN** a copy of either script truncated at a line boundary before its last line is executed directly
- **THEN** no server files are replaced or deleted

#### Scenario: Mid-line truncated script

- **WHEN** a copy of either script truncated mid-line, without a trailing newline, is executed directly
- **THEN** the script exits without running the installer and no server files are replaced or deleted

### Requirement: Progress Output

The Windows PowerShell script SHALL NOT show download progress output.

#### Scenario: Downloading the Memos binary via PowerShell

- **WHEN** `memos-server-updater.ps1` downloads the binary
- **THEN** the download completes without progress output

### Requirement: Installation Guardrails

Both updater scripts on their supported platforms SHALL abort without replacing the current binary if a critical step fails.

#### Scenario: Download or extraction failure

- **WHEN** the release lookup fails, the download of the Memos asset fails, the SHA256 sum is mismatched, or extraction validation fails
- **THEN** the script aborts the update process and does not continue with replacement steps

### Requirement: Verify Download Integrity

Both updater scripts on their supported platforms SHALL verify release checksums before installation.

#### Scenario: Release asset downloaded

- **WHEN** the release artifact and SHA256 sums are downloaded
- **THEN** the script compares the expected and computed SHA256 values
- **AND** aborts if they do not match
