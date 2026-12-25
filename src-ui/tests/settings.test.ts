import { beforeEach, describe, expect, it, mock } from "bun:test";
import type { Operation } from "fast-json-patch";

import type { Config } from "../src/lib/types/gen/Config";
import type { ConfigUpdateResult } from "../src/lib/types/gen/ConfigUpdateResult";

const mockedSetAppConfig = mock<(patch: Operation[]) => Promise<ConfigUpdateResult>>();
// NOTE: mocked as a whole module shared with settingsSection.test.ts in the
// same run — the factory must provide every export either suite imports.
const mockedGetAppConfig = mock<() => Promise<Config>>();
const mockedGetDefaultAppConfig = mock<() => Promise<Config>>();
const mockedPathExists = mock<(path: string) => Promise<boolean>>();

mock.module("../src/lib/tauri", () => ({
    getAppConfig: mockedGetAppConfig,
    getDefaultAppConfig: mockedGetDefaultAppConfig,
    setAppConfig: mockedSetAppConfig,
    pathExists: mockedPathExists
}));

const { patchConfig, savedConfigRestartUnavailable } = await import("../src/lib/settings");

function configWithTheme(theme: string): Config {
    return {
        memos: {
            binary_path: null,
            working_dir: null,
            data: null,
            demo: false,
            mode: "prod",
            addr: "127.0.0.1",
            port: 5230,
            env: { enabled: false, vars: null }
        },
        memospot: {
            backups: { enabled: true, path: null },
            env: { enabled: false, vars: null },
            migrations: { enabled: true },
            log: { enabled: false },
            remote: { enabled: false, url: null, user_agent: null },
            server_updater: { source: null, globs: {} },
            updater: { enabled: true, check_interval: "3d", last_check: null },
            window: {
                center: true,
                fullscreen: false,
                resizable: true,
                maximized: false,
                width: 1280,
                height: 720,
                x: 0,
                y: 0,
                hide_menu_bar: false,
                theme: theme,
                reduce_animation: false,
                locale: null
            }
        }
    };
}

describe("patchConfig", () => {
    beforeEach(() => {
        mockedSetAppConfig.mockClear();
    });

    it("propagates the back-end error message when the write is rejected", async () => {
        // GIVEN a backend write that rejects
        // WHEN the config is patched THEN its error message propagates
        mockedSetAppConfig.mockRejectedValue(new Error("persistence failed"));

        await expect(
            patchConfig(configWithTheme("light"), configWithTheme("dark"))
        ).rejects.toThrow("persistence failed");
    });

    it("returns the update result for updates that apply live", async () => {
        // GIVEN a backend update that applies without a restart
        // WHEN the config is patched THEN its live-apply result returns
        mockedSetAppConfig.mockResolvedValue({
            restart_required: false,
            server_hot_restart_needed: false
        });

        const result = await patchConfig(configWithTheme("light"), configWithTheme("dark"));

        expect(result).toEqual({ restart_required: false, server_hot_restart_needed: false });
    });

    it("returns the update result when the update requires a restart", async () => {
        // GIVEN a backend update that requires a restart
        // WHEN the config is patched THEN its restart result returns
        mockedSetAppConfig.mockResolvedValue({
            restart_required: true,
            server_hot_restart_needed: false
        });

        const result = await patchConfig(configWithTheme("light"), configWithTheme("dark"));

        expect(result).toEqual({ restart_required: true, server_hot_restart_needed: false });
    });

    it("skips the request entirely when there is no diff", async () => {
        // GIVEN identical saved and edited configs
        // WHEN patched THEN no backend write is requested
        const config = configWithTheme("light");

        const result = await patchConfig(config, config);

        expect(result).toBe(false);
        expect(mockedSetAppConfig).not.toHaveBeenCalled();
    });
});

describe("savedConfigRestartUnavailable", () => {
    function configWithRemote(enabled: boolean, url: string | null): Config {
        const config = configWithTheme("light");
        config.memospot.remote.enabled = enabled;
        config.memospot.remote.url = url;
        return config;
    }

    it("allows restart for managed and localhost-equivalent saved configs", () => {
        // GIVEN managed or localhost-equivalent saved configs
        // WHEN restart availability is judged THEN restart stays available
        expect(savedConfigRestartUnavailable(configWithRemote(false, null))).toBe(false);
        expect(
            savedConfigRestartUnavailable(configWithRemote(false, "https://example.com/"))
        ).toBe(false);
        expect(savedConfigRestartUnavailable(configWithRemote(true, ""))).toBe(false);
        // Debug frontends (DEV) resolve the saved port bumped by one,
        // mirroring the backend debug override.
        const effectivePort = import.meta.env.DEV ? 5231 : 5230;
        expect(
            savedConfigRestartUnavailable(
                configWithRemote(true, `http://localhost:${effectivePort}/`)
            )
        ).toBe(false);
    });

    it("blocks restart for remote and invalid saved configs", () => {
        // GIVEN remote or lexically invalid saved configs
        // WHEN restart availability is judged THEN restart is blocked,
        // except backslash-authority forms that normalize to the
        // managed localhost URL, which stay available
        expect(
            savedConfigRestartUnavailable(configWithRemote(true, "https://example.com/"))
        ).toBe(true);
        expect(
            savedConfigRestartUnavailable(configWithRemote(true, "http://localhost:9999/"))
        ).toBe(true);
        expect(savedConfigRestartUnavailable(configWithRemote(true, "not a url"))).toBe(true);
        // Forms WHATWG URL accepts but the backend rejects lexically
        expect(
            savedConfigRestartUnavailable(configWithRemote(true, "http://localhost:5230/#"))
        ).toBe(true);
        expect(
            savedConfigRestartUnavailable(configWithRemote(true, "http://localhost:5230/?"))
        ).toBe(true);
        expect(
            savedConfigRestartUnavailable(configWithRemote(true, "http://@localhost:5230/"))
        ).toBe(true);
        expect(
            savedConfigRestartUnavailable(configWithRemote(true, "http:/localhost:5230/"))
        ).toBe(true);
        // Backslash authority forms mirror the backend scan (which
        // ends authority only at `/`, `?`, `#`): a backslash before
        // the host normalizes to the managed URL, while `@` after a
        // backslash still lands inside the backend authority.
        const effectivePort = import.meta.env.DEV ? 5231 : 5230;
        expect(
            savedConfigRestartUnavailable(
                configWithRemote(true, `http://\\localhost:${effectivePort}/`)
            )
        ).toBe(false);
        expect(
            savedConfigRestartUnavailable(
                configWithRemote(true, `http://localhost:${effectivePort}\\@x\\..`)
            )
        ).toBe(true);
        expect(
            savedConfigRestartUnavailable(
                configWithRemote(true, "https://user:pass@example.com/")
            )
        ).toBe(true);
    });
});
