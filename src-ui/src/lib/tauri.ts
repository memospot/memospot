/*
 * Tauri Handlers.
 *
 * The Rust back-end is in `crates/memospot/src/cmd`.
 */

import { isTauri, invoke as TauriInvoke } from "@tauri-apps/api/core";
import { open as TauriOpen } from "@tauri-apps/plugin-shell";
import type { Operation } from "fast-json-patch";
import type { BackupEntry } from "./types/gen/BackupEntry";
import type { BackupManagerState } from "./types/gen/BackupManagerState";
import type { Config } from "./types/gen/Config";
import type { ConfigUpdateResult } from "./types/gen/ConfigUpdateResult";
import type { ReleaseListPage } from "./types/gen/ReleaseListPage";
import type { RemoteUrlResult } from "./types/gen/RemoteUrlResult";
import type { ResolveAssetResult } from "./types/gen/ResolveAssetResult";
import type { RestartMemosServerResult } from "./types/gen/RestartMemosServerResult";
import type { ServerSpawnFailure } from "./types/gen/ServerSpawnFailure";
import type { ServerTarget } from "./types/gen/ServerTarget";
import type { ServerUpdaterPreferences } from "./types/gen/ServerUpdaterPreferences";
import type { ServerUpdaterState } from "./types/gen/ServerUpdaterState";

const browserError = new Error("Not running in Tauri!");
const TAURI = typeof window !== "undefined" && isTauri();
const invoke = TAURI ? TauriInvoke : async () => Promise.reject(browserError.message);

/**
 * Open a URL.
 * @param url URL to open
 */
export async function open(url: string): Promise<void> {
    if (TAURI) {
        await TauriOpen(url);
    } else {
        window.open(url);
    }
}

/**
 * Get the resolved server state.
 */
export async function getServerState(): Promise<ServerTarget> {
    return (await invoke("get_server_state")) as ServerTarget;
}

/**
 * Get the managed server spawn failure, if startup recorded one.
 */
export async function getSpawnFailure(): Promise<ServerSpawnFailure | null> {
    return (await invoke("get_spawn_failure")) as ServerSpawnFailure | null;
}

/**
 * Normalize a remote URL through the backend-owned rules.
 *
 * Returns the normalized URL for a valid value (empty selects the managed
 * server) or the stable rejection kind for an invalid value.
 */
export async function normalizeRemoteUrl(rawUrl: string): Promise<RemoteUrlResult> {
    return (await invoke("normalize_remote_url", { rawUrl: rawUrl })) as RemoteUrlResult;
}

/**
 * Ping Memos server.
 *
 * @returns true if /healthz endpoint returns "Service ready."
 */
export async function pingMemos(memosUrl: string, timeoutMillis = 1000): Promise<boolean> {
    return (await invoke("ping_memos", {
        memosUrl: memosUrl,
        timeoutMillis: timeoutMillis
    })) as boolean;
}

export async function getAppTheme(): Promise<string | null> {
    return (await invoke("get_theme")) as string | null;
}

export async function getReduceAnimationStatus(): Promise<boolean> {
    return (await invoke("get_reduce_animation_status")) as boolean;
}

/**
 * Get the stored locale preference.
 *
 * Returns user preference, which can be an explicit locale or `system`.
 */
export async function getLocalePreference(): Promise<string> {
    return (await invoke("get_locale_preference")) as string;
}

/**
 * Get the currently active backend locale.
 */
export async function getEffectiveLocale(): Promise<string> {
    return (await invoke("get_effective_locale")) as string;
}

/**
 * Set the application locale.
 * @param tag the locale to set
 * @returns the update result, including whether a restart is required
 */
export async function setAppLocale(tag: string): Promise<ConfigUpdateResult> {
    return (await invoke("set_locale", { new: tag })) as ConfigUpdateResult;
}

/**
 * Get an environment variable.
 */
export async function getEnv(name: string): Promise<string> {
    return (await invoke("get_env", { name: name })) as string;
}

export async function getAppConfig(): Promise<Config> {
    return (await invoke("get_config")) as Config;
}

export async function getDefaultAppConfig(): Promise<Config> {
    return (await invoke("get_default_config")) as Config;
}

/**
 * Set the configuration.
 *
 * Only the settings window may call this command.
 *
 * Takes a JSON Patch (RFC 6902) as the argument.
 *
 * Rejects invalid patches and persistence failures instead of resolving false.
 * @param JSONPatch
 * @returns the update result, including whether a restart is required
 */
export async function setAppConfig(JSONPatch: Operation[]): Promise<ConfigUpdateResult> {
    return (await invoke("set_config", { patch: JSONPatch })) as ConfigUpdateResult;
}

/**
 * Check if a path exists.
 *
 * @param path
 * @returns boolean
 */
export async function pathExists(path: string): Promise<boolean> {
    return (await invoke("path_exists", { path: path })) as boolean;
}

/**
 * Open the settings window.
 */
export async function openSettings(): Promise<void> {
    await invoke("open_settings");
}

/**
 * Restart the application in place.
 */
export async function restartApp(): Promise<void> {
    await invoke("restart_app");
}

/**
 * Restart the managed Memos server onto the current configuration.
 *
 * Only the settings window may call this command. The operation
 * reports its outcome in the result instead of rejecting.
 */
export async function restartMemosServer(): Promise<RestartMemosServerResult> {
    return (await invoke("restart_memos_server")) as RestartMemosServerResult;
}

/**
 * Server-updater commands. Only the server-updater window may
 * call these; the backend rejects every other window label.
 */
export async function getServerUpdaterState(): Promise<ServerUpdaterState> {
    return (await invoke("get_server_updater_state")) as ServerUpdaterState;
}

export async function listServerUpdaterReleases(
    source: string,
    page: number
): Promise<ReleaseListPage> {
    return (await invoke("list_server_updater_releases", {
        source: source,
        page: page
    })) as ReleaseListPage;
}

export async function resolveServerUpdaterAsset(
    source: string,
    tag: string,
    globOverride: string | null
): Promise<ResolveAssetResult> {
    return (await invoke("resolve_server_updater_asset", {
        source: source,
        tag: tag,
        globOverride: globOverride
    })) as ResolveAssetResult;
}

export async function startServerUpdaterInstall(
    source: string,
    tag: string,
    assetName: string,
    assetSize: number,
    globOverride: string | null
): Promise<void> {
    await invoke("start_server_updater_install", {
        source: source,
        tag: tag,
        assetName: assetName,
        assetSize: assetSize,
        globOverride: globOverride
    });
}

export async function adoptBundledServer(
    expectedCurrentVersion: string | null,
    expectedBundledVersion: string | null
): Promise<void> {
    await invoke("adopt_bundled_server", {
        expectedCurrentVersion: expectedCurrentVersion,
        expectedBundledVersion: expectedBundledVersion
    });
}

export async function confirmServerUpdaterUnverified(): Promise<void> {
    await invoke("confirm_server_updater_unverified");
}

export async function cancelServerUpdaterInstall(): Promise<void> {
    await invoke("cancel_server_updater_install");
}

export async function rollbackServerUpdater(backupId: string): Promise<void> {
    await invoke("rollback_server_updater", { backupId: backupId });
}

export async function recoverServerUpdater(): Promise<void> {
    await invoke("recover_server_updater");
}

export async function setServerUpdaterSource(
    source: string
): Promise<ServerUpdaterPreferences> {
    return (await invoke("set_server_updater_source", {
        source: source
    })) as ServerUpdaterPreferences;
}

export async function setServerUpdaterGlob(
    source: string,
    glob: string | null
): Promise<ServerUpdaterPreferences> {
    return (await invoke("set_server_updater_glob", {
        source: source,
        glob: glob
    })) as ServerUpdaterPreferences;
}

/**
 * Backup-manager commands. Only the backup-manager window may
 * call the manager operations; `openBackupManager` is limited
 * to the settings and server-updater windows. The backend
 * rejects every other window label.
 */
export async function openBackupManager(): Promise<void> {
    await invoke("open_backup_manager");
}

export async function getBackupManagerState(): Promise<BackupManagerState> {
    return (await invoke("get_backup_manager_state")) as BackupManagerState;
}

export async function listBackups(): Promise<BackupEntry[]> {
    return (await invoke("list_backups")) as BackupEntry[];
}

export async function verifyBackup(backupId: string): Promise<void> {
    await invoke("verify_backup", { backupId: backupId });
}

export async function createBackup(): Promise<void> {
    await invoke("create_backup");
}

export async function restoreBackup(backupId: string): Promise<void> {
    await invoke("restore_backup", { backupId: backupId });
}

export async function deleteBackup(backupId: string): Promise<void> {
    await invoke("delete_backup", { backupId: backupId });
}

export async function cancelBackupOperation(): Promise<void> {
    await invoke("cancel_backup_operation");
}
