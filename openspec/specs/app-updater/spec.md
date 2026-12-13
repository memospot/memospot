# app-updater Specification

## Purpose

Keep the application current by checking for updates in the background and offering to install them.

## Requirements

### Requirement: Automatic update checks

The application SHALL check for updates in the background when automatic updates are enabled, the configured interval has elapsed, and the app is not running as a Flatpak.

#### Scenario: Update available

- **WHEN** a check finds a newer version
- **THEN** the user is prompted to install it
- **AND** the shutdown sequence completes before the new version starts (see configuration-state)
- **AND** the application restarts after installation

#### Scenario: Install fails

- **WHEN** downloading or installing an available update fails
- **THEN** the user is offered to open the release page manually

#### Scenario: Installer launch fails after shutdown

- **WHEN** downloading succeeds but launching the installer fails after the shutdown sequence ran
- **THEN** the user is offered the release page and the application restarts the current version

#### Scenario: Install fails and the manual prompt is declined

- **WHEN** the manual prompt is declined after a failed install and the shutdown sequence did not run
- **THEN** the application keeps running the current version without restarting

#### Scenario: No update found

- **WHEN** a check finds no newer version
- **THEN** no prompt is shown

#### Scenario: Check fails

- **WHEN** an automatic check fails
- **THEN** no message is shown

#### Scenario: User declines installation

- **WHEN** the user declines the installation prompt
- **THEN** the current version keeps running without downloading

### Requirement: Manual update check feedback

When manually checking for updates, the user SHALL be told the outcome: a no-update message when none is available, and a failure message when the check itself fails.

#### Scenario: Manual check finds no update

- **WHEN** the user manually checks for updates and none is available
- **THEN** a no-update message is shown

#### Scenario: Manual check fails

- **WHEN** the user manually checks for updates and the check fails
- **THEN** a failure message is shown
