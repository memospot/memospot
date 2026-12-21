# desktop-client Specification

## Purpose

Run the Memos frontend against either the managed local Memos server or a configured remote server, with validated URLs and app-wide zoom controls.

## Requirements

### Requirement: Resolve Startup Server Mode

The system SHALL resolve the runtime Memos URL from configuration and determine whether to run a managed local server or client mode.

#### Scenario: Remote server not enabled

- **WHEN** `memospot.remote.enabled` is not `true` or `memospot.remote.url` is empty
- **AND** the configured Memos binary path is usable (see runtime-configuration)
- **THEN** Memospot uses `http://localhost:<port>/` as its runtime URL, where `<port>` is the configured Memos port or a free port chosen when the configured port is busy
- **AND** starts the managed local Memos server (see memos-server-management)

#### Scenario: Remote server enabled with a valid URL

- **WHEN** `memospot.remote.enabled` is `true` and `memospot.remote.url` is a valid `http` or `https` URL
- **THEN** Memospot uses that normalized remote URL as its runtime URL
- **AND** treats the app as client mode unless the resolved URL matches the managed localhost pattern

#### Scenario: Managed server binary is unusable

- **WHEN** the resolved server target is the managed local server and the configured Memos binary path cannot be used (see runtime-configuration)
- **THEN** Memospot resolves the recoverable invalid-binary state instead of a local runtime URL

#### Scenario: Remote server enabled with an invalid URL

- **WHEN** `memospot.remote.enabled` is `true` and `memospot.remote.url` is non-empty but not a valid `http` or `https` URL
- **THEN** Memospot does not start the managed local server
- **AND** does not use the configured value as its runtime URL
- **AND** starts in a recoverable invalid-configuration state (see memos-server-management)

#### Scenario: Remote URL points at the managed local server

- **WHEN** the configured remote URL resolves to the managed localhost address
- **THEN** Memospot treats it as the managed local server

#### Scenario: Hot restart re-resolves mode and port

- **WHEN** an in-place server restart applies saved server settings (see memos-server-management)
- **THEN** the runtime URL reflects the re-resolved mode and port without an app restart
- **AND** a switch between local and remote targets in the same save is never applied in place (see configuration-state)

### Requirement: Settings UI Remote URL Validation

The settings UI SHALL normalize and validate a remote URL before persisting it.

#### Scenario: User enters a remote URL in settings

- **WHEN** the user edits the remote URL in settings
- **THEN** an empty value means the managed server
- **AND** a non-empty value requires an explicit `http://` or `https://` authority and a trailing `/`
- **AND** validates the URL on save, even if the field was not blurred
- **AND** checks reachability on blur or Enter and reports an unreachable server without blocking a syntactically valid save
- **AND** rejects an invalid value, restores the previous value, and shows an error

#### Scenario: Enabling remote mode with an invalid URL

- **WHEN** a settings change enables remote mode with an invalid URL
- **THEN** the change is rejected and the saved configuration is unchanged

### Requirement: Zoom In Hotkey

The system SHALL increase webview zoom when the user presses `Ctrl+=` (or `Cmd+=` on macOS), including numpad equivalents.

#### Scenario: User zooms in

- **WHEN** user presses the zoom-in hotkey
- **THEN** the webview zoom factor increases by a fixed step of `0.1`

### Requirement: Zoom Out Hotkey

The system SHALL decrease webview zoom when the user presses `Ctrl+-` (or `Cmd+-` on macOS), including numpad equivalents.

#### Scenario: User zooms out

- **WHEN** user presses the zoom-out hotkey
- **THEN** the webview zoom factor decreases by a fixed step of `0.1`

### Requirement: Reset Zoom Hotkey

The system SHALL reset the webview zoom level to the default when the user presses `Ctrl+0` (or `Cmd+0` on macOS).

#### Scenario: User resets zoom

- **WHEN** user presses the reset-zoom hotkey
- **THEN** the webview zoom factor returns to its base 100% scale

### Requirement: Zoom Bounds

The system SHALL clamp zoom changes to a safe range.

#### Scenario: Repeated zoom in/out

- **WHEN** the user keeps pressing zoom-in past 500% or zoom-out past 20%
- **THEN** zoom is clamped to the range `0.2` through `5.0`
