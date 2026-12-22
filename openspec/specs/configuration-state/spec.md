# configuration-state Specification

## Purpose

Define how settings changes are persisted, when they require a restart, and how live settings and window state are applied.

## Requirements

### Requirement: Settings changes persist atomically

A valid settings change SHALL be written to `memospot.yaml` before the UI reports success. An invalid change or a failed write SHALL leave the file unchanged and report failure.

#### Scenario: Concurrent changes are both kept

- **WHEN** two settings changes target different fields at the same time
- **THEN** both changes are retained and neither overwrites the other

#### Scenario: Invalid change

- **WHEN** a change cannot be parsed or produces an invalid configuration
- **THEN** it is rejected, the saved configuration is unchanged, and the file is not rewritten

#### Scenario: Dormant invalid remote URL

- **WHEN** a settings change leaves `memospot.remote.url` and `memospot.remote.enabled` unchanged while the stored remote URL is invalid
- **THEN** the change is accepted and persisted
- **AND** the stored remote URL is not altered

#### Scenario: Disabling remote with an invalid stored URL

- **WHEN** the user disables remote mode while the stored remote URL is invalid
- **THEN** the change is accepted and persisted

Remote URL validity is owned by desktop-client.

#### Scenario: Write fails

- **WHEN** a valid change cannot be written to the file
- **THEN** the update is reported as failed and is not presented as successful

### Requirement: Restart impact is reported

A save SHALL report that a restart is required while the saved configuration differs in a startup-only setting from the comparison values (the configuration as established at startup, including startup-resolved values, updated by window state the window itself changed and by hot-applied Memos server-start fields after a successful in-place server restart). Moving, resizing, or maximizing the window SHALL NOT by itself cause a later save to report a restart.

#### Scenario: Persisted update without restart impact

- **WHEN** the update is valid, persisted, and the saved configuration matches the comparison values in startup-only settings
- **THEN** the update reports success with no restart required

#### Scenario: Persisted update with restart impact

- **WHEN** the saved configuration differs in a startup-only setting from the comparison values, including after an earlier restart-required change
- **THEN** the update reports success with a restart required and the restart notice is presented

#### Scenario: Window changes do not force a restart

- **WHEN** the window moves, resizes, or maximizes and the user then saves an unrelated setting
- **THEN** the update reports success with no restart required for the window changes

### Requirement: Settings apply in three tiers

Live settings (theme, reduce-animation, locale) SHALL apply without a restart. Saved Memos server-start settings SHALL restart the managed server in place when both previous and saved configurations intend the local server and the remote URL is unchanged (see memos-server-management). Every other startup-only difference SHALL remain full-restart-required; a remote-target switch in either direction SHALL never hot-apply.

#### Scenario: Locale is changed

- **WHEN** the user changes the locale through the settings UI and the update succeeds
- **THEN** the locale preference is persisted, the UI and application menu are updated, and no restart is required solely for the locale change

#### Scenario: Server-start save hot-applies

- **WHEN** the user changes Memos server-start settings (`memos.binary_path`, `memos.working_dir`, `memos.data`, `memos.demo`, `memos.mode`, `memos.addr`, `memos.port`, `memos.env`) in the Memos settings section while both configurations intend the local server, the saved settings resolve successfully, and the remote URL is unchanged
- **THEN** the values are persisted, the managed server restarts in place with the new values without restarting Memospot and without an extra prompt, and success is reported with no restart required for the absorbed fields (unresolvable saved settings are covered by "Invalid new configuration leaves the old server running" in memos-server-management)

#### Scenario: Later saves do not repeat absorbed fields

- **WHEN** the user saves an unrelated setting after a successful in-place restart
- **THEN** no restart is reported as required for the fields the restart absorbed

#### Scenario: Remote switch in the same save stays full-restart

- **WHEN** a save changes server-start settings and switches the resolved target between local and remote in the same save, in either direction
- **THEN** the values are persisted and reported as restart-required, and the running server is not restarted or switched in place

#### Scenario: Failed hot apply keeps the divergence

- **WHEN** the in-place restart after a server-start save fails
- **THEN** the error is reported together with the restart-required notice, the saved configuration is kept, and a restart is still reported as required

#### Scenario: The running server keeps startup values for full-restart settings

- **WHEN** the user changes remote-server or other full-restart-only configuration
- **THEN** the values are persisted and reported as restart-required while the current server process and active URL continue using their startup values

### Requirement: Server Updater Preferences

Server-updater preferences (release source selection and per-source asset glob overrides) SHALL persist immediately when set from the updater window, outside the settings save flow. Only user-edited globs SHALL be stored; a source without an edited glob uses auto resolution. Preference changes SHALL never report a restart as required and SHALL never restart the managed server.

#### Scenario: Source selection persists without restart impact

- **WHEN** the user changes the updater source selection
- **THEN** the selection is persisted immediately and no restart is reported as required

#### Scenario: Edited glob persists per source

- **WHEN** the user edits the asset glob for a source
- **THEN** only that source's edited glob is stored and used for later resolutions from that source

#### Scenario: Reset glob resumes auto resolution

- **WHEN** the user resets an edited glob to auto
- **THEN** the stored override for that source is removed and auto patterns apply again

### Requirement: Window state is saved without losing settings

Window move, resize, and maximize SHALL update the saved window state without losing a concurrent settings change. Geometry reported while maximized SHALL NOT overwrite the saved geometry, and events without a maximized toggle SHALL leave the saved maximized preference unchanged. Quitting SHALL persist changed window state.

#### Scenario: Window state moves during a settings change

- **WHEN** the window moves while a settings save is in progress
- **THEN** both the settings change and the window state are present in the saved configuration

#### Scenario: Maximizing is recorded and persisted

- **WHEN** the window toggles to maximized and the configuration is saved on shutdown
- **THEN** the saved configuration records the maximized state and the saved geometry is unchanged

#### Scenario: Shutdown drains, persists, then stops the server

- **WHEN** Memospot shuts down for quit, restart, or update installation
- **THEN** queued window-state updates drain first, the changed configuration persists second, and the managed server stops last

#### Scenario: User-requested restart restarts the application

- **WHEN** the user asks Memospot to restart after a saved change
- **THEN** the shutdown sequence completes and the application restarts instead of quitting

#### Scenario: Stale maximized events keep the saved preference

- **WHEN** maximized window events arrive without a maximized toggle after the saved preference changed via settings
- **THEN** the saved maximized preference is unchanged

### Requirement: Existing configuration remains compatible

An existing valid `memospot.yaml` SHALL load without the file being rewritten on load and without an implicit reset to defaults.

#### Scenario: Existing configuration is opened

- **WHEN** Memospot starts with an existing valid `memospot.yaml`
- **THEN** the file is accepted as-is and its fields are recognized

### Requirement: Settings updates are accepted only from the settings window

A request to change persisted configuration through the generic settings-update interface SHALL be accepted only from the settings window. A request from the main Memos window, a cloned main window, or any other window SHALL be rejected without applying or persisting any part of the change.

#### Scenario: Settings window saves a change

- **WHEN** the settings window submits a valid settings update
- **THEN** the update is applied and persisted

#### Scenario: Main Memos window attempts a settings update

- **WHEN** the main Memos window submits a settings update
- **THEN** the request is rejected, the caller receives an error, and the saved configuration is unchanged

#### Scenario: Cloned main window attempts a settings update

- **WHEN** a cloned main window submits a settings update
- **THEN** the request is rejected and the saved configuration is unchanged

#### Scenario: Rejected update has no side effects

- **WHEN** a settings update is rejected because it came from a window other than the settings window
- **THEN** no locale change, restart notice, or configuration file rewrite occurs
