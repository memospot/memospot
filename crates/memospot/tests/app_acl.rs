//! Static coverage check for app command permissions.
//!
//! Tauri denies every app command without a matching `allow-*` permission once
//! the app ACL manifest exists. `MockRuntime` does not enforce the ACL, so this
//! test keeps the handler list, manifest, and capabilities in sync.

const LIB_RS: &str = include_str!("../src/lib.rs");
const APP_MANIFEST: &str = include_str!("../permissions/app.toml");
const DEFAULT_CAPABILITY: &str = include_str!("../capabilities/default.toml");
const PASTE_IMAGE_CAPABILITY: &str = include_str!("../capabilities/paste-image.toml");

fn registered_commands() -> Vec<String> {
    let marker = "generate_handler![";
    let start = LIB_RS.find(marker).expect("handler list") + marker.len();
    let end = LIB_RS[start..].find("])").expect("handler list end") + start;

    LIB_RS[start..end]
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            let rest = line
                .strip_prefix("cmd::")
                .or_else(|| line.strip_prefix("paste_image::"))
                .or_else(|| line.strip_prefix("server_updater::commands::"))
                .or_else(|| line.strip_prefix("backup_manager::commands::"))?;
            let name = rest.trim_end_matches(',').trim();
            (!name.is_empty()).then(|| name.to_string())
        })
        .collect()
}

fn permission_identifier(command: &str) -> String {
    format!("allow-{}", command.replace('_', "-"))
}

#[test]
fn every_registered_command_has_permission_and_capability() {
    // GIVEN the commands registered on the Tauri builder
    let commands = registered_commands();
    assert!(!commands.is_empty(), "handler list should not be empty");

    for command in commands {
        let permission = permission_identifier(&command);

        // THEN each command has an app permission
        assert!(
            APP_MANIFEST.contains(&format!("commands.allow = [\"{command}\"]")),
            "missing permission for `{command}` in permissions/app.toml"
        );

        if command == "request_paste_image" {
            // AND the Linux paste read is the only command granted to remote pages
            assert!(
                PASTE_IMAGE_CAPABILITY.contains(&permission),
                "missing `{permission}` in capabilities/paste-image.toml"
            );
            assert!(
                !DEFAULT_CAPABILITY.contains(&permission),
                "`{permission}` must not be granted to local pages"
            );
        } else {
            // AND every other command remains local-only
            assert!(
                DEFAULT_CAPABILITY.contains(&permission),
                "missing `{permission}` in capabilities/default.toml"
            );
            assert!(
                !PASTE_IMAGE_CAPABILITY.contains(&permission),
                "`{permission}` must not be granted to remote pages"
            );
        }
    }
}
