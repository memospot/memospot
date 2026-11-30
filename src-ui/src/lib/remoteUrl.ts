/**
 * Remote Memos server URL normalization.
 *
 * Mirrors the Rust resolver in `crates/memospot/src/remote.rs`: explicit
 * `http://` or `https://`, a non-empty authority, no credentials, no query or
 * fragment, and a path that ends with `/`.
 */

import type { RemoteUrlErrorKind } from "./types/gen/RemoteUrlErrorKind";

export type RemoteUrlResult =
    | { ok: true; url: string }
    | { ok: false; reason: RemoteUrlErrorKind };

export function normalizeRemoteUrl(raw: string): RemoteUrlResult {
    const trimmed = raw.trim();
    if (trimmed.length === 0) {
        return { ok: true, url: "" };
    }

    if (!/^https?:\/\//i.test(trimmed)) {
        return {
            ok: false,
            reason: trimmed.includes("://") ? "unsupportedScheme" : "missingScheme"
        };
    }

    if (!/^https?:\/\/[^/?#]+/i.test(trimmed)) {
        return { ok: false, reason: "missingHost" };
    }

    const authority = trimmed.slice(trimmed.indexOf("://") + 3).split(/[/?#]/, 1)[0];
    if (authority.includes("@")) {
        return { ok: false, reason: "credentialsNotAllowed" };
    }

    if (trimmed.includes("?") || trimmed.includes("#")) {
        return { ok: false, reason: "queryOrFragmentNotAllowed" };
    }

    let url: URL;
    try {
        url = new URL(trimmed);
    } catch {
        return { ok: false, reason: "invalid" };
    }

    if (url.protocol !== "http:" && url.protocol !== "https:") {
        return { ok: false, reason: "unsupportedScheme" };
    }
    if (url.hostname.length === 0) {
        return { ok: false, reason: "missingHost" };
    }
    if (url.username.length > 0 || url.password.length > 0) {
        return { ok: false, reason: "credentialsNotAllowed" };
    }
    if (!url.pathname.endsWith("/")) {
        url.pathname = `${url.pathname}/`;
    }

    return { ok: true, url: url.toString() };
}
