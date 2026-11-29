/*
 * Memos canvas theme polyfill.
 *
 * Runs at document start on every page load, before Memos CSS and scripts.
 * Restores the saved Memos theme so the first paint uses the correct canvas
 * color instead of the default light/paper theme.
 *
 * Relies on Memos's `memos-theme` storage key and `data-theme` values. Scoped
 * to the configured Memos origin and the top frame so the local app pages and
 * embedded frames keep their own theming. Memos can later replace this with
 * the signed-in user's server-side theme.
 */
(() => {
    const memosOrigin = "__MEMOSPOT_MEMOS_ORIGIN__";
    if (window.top !== window || location.origin !== memosOrigin) return;

    const preferences = ["system", "default", "default-dark", "paper"];
    const colors = {
        light: "#fafafa",
        dark: "#0f0f0f",
        paper: "#f5ede4"
    };
    let saved = "system";
    try {
        saved = localStorage.getItem("memos-theme") || "system";
    } catch {
        // Storage can be unavailable; fall back to the system theme.
    }
    const preference = preferences.includes(saved) ? saved : "system";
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
