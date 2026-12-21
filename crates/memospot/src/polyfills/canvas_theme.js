/*
 * Memos canvas theme polyfill.
 *
 * Runs at document start on every page load, before Memos CSS and scripts.
 * Restores the saved Memos theme so the first paint uses the correct canvas
 * color instead of the default light/paper theme.
 *
 * Relies on Memos's `memos-theme` storage key and `data-theme` values. Scoped
 * to the configured Memos origin and the top frame so the local app pages and
 * embedded frames keep their own theming. A hot restart can rebind the
 * managed server onto a different loopback port in-session; the script
 * captured at window build names the startup origin and cannot be
 * re-registered, so loopback HTTP origins are accepted too (the main
 * window only loads the loader or the configured server there), and the
 * theme preference is carried across the port change in a cookie, which
 * is port-agnostic where local storage is not. Memos can later replace
 * this with the signed-in user's server-side theme.
 */
(() => {
    const memosOrigin = "__MEMOSPOT_MEMOS_ORIGIN__";
    const isLoopbackHttp =
        location.protocol === "http:" &&
        (location.hostname === "localhost" ||
            location.hostname === "127.0.0.1" ||
            location.hostname === "::1" ||
            location.hostname === "[::1]");
    if (window.top !== window || !(location.origin === memosOrigin || isLoopbackHttp)) return;

    const preferences = ["system", "default", "default-dark", "paper"];
    const colors = {
        light: "#fafafa",
        dark: "#0f0f0f",
        paper: "#f5ede4"
    };
    const readCookie = (name) => {
        try {
            const row = document.cookie
                .split("; ")
                .find((candidate) => candidate.startsWith(`${name}=`));
            return row ? decodeURIComponent(row.slice(name.length + 1)) : null;
        } catch {
            return null;
        }
    };
    // A fresh carry cookie (set by the restart funnel just before
    // navigating) outranks this origin's local storage: returning
    // to a previously visited port must not resurrect its stale
    // stored theme over the theme chosen on the later port.
    let saved;
    let fromCarry = false;
    const carry = readCookie("memospot-theme-carry");
    if (carry && preferences.includes(carry)) {
        saved = carry;
        fromCarry = true;
    }
    if (!saved) {
        try {
            saved = localStorage.getItem("memos-theme");
        } catch {
            // Storage can be unavailable; fall back to the cookie/system theme.
        }
    }
    let fromCookie = false;
    if (!saved) {
        const cookieValue = readCookie("memospot-theme");
        if (cookieValue && preferences.includes(cookieValue)) {
            saved = cookieValue;
            fromCookie = true;
        }
    }
    const preference = preferences.includes(saved) ? saved : "system";
    try {
        document.cookie = `memospot-theme=${encodeURIComponent(preference)}; path=/; max-age=31536000; SameSite=Lax`;
    } catch {
        // Cookie can be unavailable; the local-storage theme still applies.
    }
    if (fromCarry) {
        try {
            localStorage.setItem("memos-theme", preference);
        } catch {
            // Storage can be unavailable; the painted theme still applies.
        }
        try {
            document.cookie = "memospot-theme-carry=; path=/; max-age=0; SameSite=Lax";
        } catch {
            // Cookie can be unavailable; a leftover carry expires shortly.
        }
    } else if (fromCookie) {
        try {
            localStorage.setItem("memos-theme", preference);
        } catch {
            // Storage can be unavailable; the painted theme still applies.
        }
    }
    const resolved =
        preference === "system"
            ? matchMedia("(prefers-color-scheme: dark)").matches
                ? "default-dark"
                : "default"
            : preference;
    const theme =
        resolved === "default" ? "light" : resolved === "default-dark" ? "dark" : "paper";

    const id = "memospot-canvas";
    const apply = () => {
        const root = document.documentElement;
        if (!root) return false;
        root.setAttribute("data-theme", theme);
        if (document.getElementById(id)) return true;
        const style = document.createElement("style");
        style.id = id;
        style.textContent = `html{background-color:${colors[theme]}}`;
        root.appendChild(style);
        window.addEventListener("load", () => style.remove(), { once: true });
        return true;
    };

    if (apply()) return;
    const observer = new MutationObserver(() => {
        if (apply()) observer.disconnect();
    });
    observer.observe(document, { childList: true });
})();
