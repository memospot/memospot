import * as jsonpatch from "fast-json-patch";
import { setAppConfig } from "./tauri";
import type { Config } from "./types/gen/Config";
import type { ConfigUpdateResult } from "./types/gen/ConfigUpdateResult";

/**
 * Generate a configuration patch (RFC 6902) and send it to the Tauri back-end.
 *
 * Returns the update result on success, or `false` when there is nothing to
 * send. Throws the back-end error message on failure; callers own toasts
 * and rollback decisions.
 */
export async function patchConfig(
    initial: Config,
    current: Config
): Promise<ConfigUpdateResult | false> {
    const diff = jsonpatch.compare(initial, current);

    if (Object.keys(diff).length === 0) return false;
    if (import.meta.env.DEV) console.log(diff);

    const result = await setAppConfig(diff);
    notifySavedConfig();
    return result;
}

/**
 * Dispatched on the settings window after every successful save, so
 * mounted sections can refresh state derived from the saved
 * configuration (not from their own form or the running server).
 */
export const SAVED_CONFIG_EVENT = "memospot:saved-config";

export function notifySavedConfig(): void {
    if (typeof window !== "undefined") {
        window.dispatchEvent(new Event(SAVED_CONFIG_EVENT));
    }
}

/**
 * Whether the manual Memos server restart is unavailable for a
 * saved configuration: its resolved target is remote or invalid.
 *
 * Mirrors the backend's server-target resolution at the saved
 * port: remote mode needs `remote.enabled` with a non-empty URL,
 * and a URL matching the managed `http://localhost:<port>/`
 * address still resolves local. Unparseable or credential/query/
 * fragment-bearing URLs resolve invalid, hence unavailable.
 * Availability tracks the saved configuration — the same input
 * the restart operation resolves — never the running snapshot,
 * so a remote toggle saved in another section takes effect here
 * immediately.
 */
export function savedConfigRestartUnavailable(config: Config): boolean {
    const remote = config.memospot.remote;
    const raw = remote.url?.trim() ?? "";
    if (!raw || remote.enabled !== true) return false;

    // Lexical rejects the backend applies before WHATWG parsing
    // (bare `?`/`#`, authority `@`, missing `//`): JS `URL`
    // normalizes several of these forms away, so consult the raw
    // string first, mirroring `parse_remote_url`.
    if (raw.includes("?") || raw.includes("#")) return true;
    const schemeEnd = raw.indexOf(":");
    if (schemeEnd < 0) return true;
    const scheme = raw.slice(0, schemeEnd).toLowerCase();
    if (scheme !== "http" && scheme !== "https") return true;
    const afterScheme = raw.slice(schemeEnd + 1);
    if (!afterScheme.startsWith("//")) return true;
    const authorityAndPath = afterScheme.slice(2);
    if (
        authorityAndPath === "" ||
        authorityAndPath.startsWith("/") ||
        authorityAndPath.startsWith("?")
    ) {
        return true;
    }
    // Mirror the backend authority scan exactly: it ends the
    // authority at `/`, `?`, or `#` only — backslashes are ordinary
    // authority characters there, and WHATWG parsing normalizes
    // them the same way `url` does for special schemes.
    const authorityEnd = authorityAndPath.search(/[\/?#]/);
    const authority =
        authorityEnd >= 0 ? authorityAndPath.slice(0, authorityEnd) : authorityAndPath;
    if (authority === "" || authority.includes("@")) return true;

    let url: URL;
    try {
        url = new URL(raw);
    } catch {
        return true;
    }
    if (
        (url.protocol !== "http:" && url.protocol !== "https:") ||
        url.username !== "" ||
        url.password !== "" ||
        url.search !== "" ||
        url.hash !== ""
    ) {
        return true;
    }
    // Debug builds bump the effective port by one (backend debug
    // overrides, clamped); mirror it so the localhost equivalence
    // compares against the port a restart would actually resolve.
    const savedPort = config.memos.port ?? 0;
    const effectivePort = import.meta.env.DEV
        ? Math.min(65535, Math.max(1, savedPort + 1))
        : savedPort;
    const urlPort = url.port === "" ? 80 : Number(url.port);
    return !(
        url.protocol === "http:" &&
        url.hostname === "localhost" &&
        urlPort === effectivePort &&
        url.pathname === "/"
    );
}
