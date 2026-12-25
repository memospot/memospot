import { beforeEach, describe, expect, it, mock } from "bun:test";
import type { Operation } from "fast-json-patch";
import type { Config } from "./types/gen/Config";
import type { ConfigUpdateResult } from "./types/gen/ConfigUpdateResult";

type Input = { theme: string; locale: string };

function baseConfig(theme: string, locale: string | null): Config {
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
                locale: locale
            }
        }
    };
}

const defaultConfig = baseConfig("system", null);
const initialConfig = baseConfig("light", "en");

const mockedSetAppConfig = mock<(patch: Operation[]) => Promise<ConfigUpdateResult>>();
const mockedGetAppConfig = mock<() => Promise<Config>>();
const mockedGetDefaultAppConfig = mock<() => Promise<Config>>();
const mockedPathExists = mock<(path: string) => Promise<boolean>>();

// NOTE: mocked as a whole module shared with tests/settings.test.ts in the
// same run — the factory must provide every export either suite imports.
mock.module("./tauri", () => ({
    getAppConfig: mockedGetAppConfig,
    getDefaultAppConfig: mockedGetDefaultAppConfig,
    setAppConfig: mockedSetAppConfig,
    pathExists: mockedPathExists
}));

mock.module("./i18n", () => ({
    m: {
        settingsConfigSaveSuccess: () => "saved",
        settingsConfigSaveFail: () => "failed",
        settingsConfigSaveRestartRequired: () => "restart required",
        settingsErrPathDoesNotExist: () => "path does not exist",
        settingsMemospotErrInvalidServer: () => "invalid server"
    }
}));

const { createSettingsSection } = await import("./settingsSection");

function makeSection(opts?: {
    live?: (keyof Input)[];
    normalize?: (input: Input, baseline: Readonly<Input>) => Input | Promise<Input>;
    validate?: (
        input: Input,
        baseline: Readonly<Input>
    ) => Partial<Record<keyof Input, string>> | Promise<Partial<Record<keyof Input, string>>>;
}) {
    return createSettingsSection<Input>({
        mapping: {
            initial: { theme: "system", locale: "system" },
            mapToInput: (cfg) => ({
                theme: (cfg.memospot.window.theme ?? "system") as string,
                locale: (cfg.memospot.window.locale ?? "system") as string
            }),
            mapFromInput: (input, cfg) => {
                cfg.memospot.window.theme = input.theme;
                cfg.memospot.window.locale = input.locale;
            },
            normalize: opts?.normalize,
            validate: opts?.validate,
            live: opts?.live
        }
    });
}

beforeEach(() => {
    mockedSetAppConfig.mockClear();
    mockedSetAppConfig.mockResolvedValue({
        restart_required: false,
        server_hot_restart_needed: false
    });
    mockedGetAppConfig.mockClear();
    mockedGetDefaultAppConfig.mockClear();
    mockedPathExists.mockClear();
    mockedPathExists.mockResolvedValue(true);
    mockedGetAppConfig.mockResolvedValue(initialConfig);
    mockedGetDefaultAppConfig.mockResolvedValue(defaultConfig);
});

describe("settingsSection — init and pending", () => {
    it("maps baseline config to input and reports not pending", async () => {
        // GIVEN the saved baseline config
        // WHEN the section initializes THEN input mirrors it, not pending
        const section = makeSection();
        await section.init();
        expect(section.input.theme).toBe("light");
        expect(section.input.locale).toBe("en");
        expect(section.hasPendingChanges).toBe(false);
    });

    it("is not pending before init and no save before init", async () => {
        // GIVEN a section that was never initialized
        // WHEN save is attempted THEN nothing is pending or written
        const section = makeSection();
        expect(section.hasPendingChanges).toBe(false);
        const result = await section.save();
        expect(result).toBe(false);
        expect(mockedSetAppConfig).not.toHaveBeenCalled();
    });

    it("editing flips pending, reset restores false", async () => {
        // GIVEN an initialized section WHEN input is edited THEN it
        // is pending, and reset restores the baseline and clears it
        const section = makeSection();
        await section.init();
        section.input.theme = "dark";
        expect(section.hasPendingChanges).toBe(true);
        section.reset();
        expect(section.input.theme).toBe("light");
        expect(section.hasPendingChanges).toBe(false);
    });

    it("loadDefaults stages defaults as pending until save (no persistence yet)", async () => {
        // GIVEN an initialized section WHEN defaults are loaded
        // THEN input holds defaults as pending, with no write yet
        const section = makeSection();
        await section.init();
        await section.loadDefaults();
        expect(section.input.theme).toBe("system");
        // loadDefaults stages defaults in input only; baseline stays saved (light)
        // so hasPendingChanges becomes true and save diffs against saved config.
        expect(section.hasPendingChanges).toBe(true);
        expect(mockedSetAppConfig).not.toHaveBeenCalled();
    });

    it("successful save advances baseline and clears pending", async () => {
        // GIVEN an edited input WHEN it saves successfully THEN
        // the baseline advances to it and pending clears
        const section = makeSection();
        await section.init();
        section.input.theme = "dark";
        const result = await section.save();
        expect(result).toEqual({ restart_required: false, server_hot_restart_needed: false });
        expect(section.hasPendingChanges).toBe(false);
        expect(section.baselineInput.theme).toBe("dark");
    });

    it("save returns the restart notice when backend reports restart_required", async () => {
        // GIVEN a backend that reports a restart is required
        // WHEN the section saves THEN that restart notice returns
        mockedSetAppConfig.mockResolvedValue({
            restart_required: true,
            server_hot_restart_needed: false
        });
        const section = makeSection();
        await section.init();
        section.input.theme = "dark";
        const result = await section.save();
        expect(result).toEqual({ restart_required: true, server_hot_restart_needed: false });
    });

    it("failed save throws and leaves input for the caller to roll back", async () => {
        // GIVEN a backend write that rejects
        // WHEN the section saves THEN it throws and keeps the edit
        mockedSetAppConfig.mockRejectedValue(new Error("persistence failed"));
        const section = makeSection();
        await section.init();
        section.input.theme = "dark";
        await expect(section.save()).rejects.toThrow("persistence failed");
        expect(section.input.theme).toBe("dark");
    });

    it("empty diff performs no write and returns false", async () => {
        // GIVEN no edits since init WHEN save runs THEN nothing is
        // written and it returns false
        const section = makeSection();
        await section.init();
        const result = await section.save();
        expect(result).toBe(false);
        expect(mockedSetAppConfig).not.toHaveBeenCalled();
    });

    it("each save persists independently", async () => {
        // GIVEN two sequential edits WHEN each saves THEN each
        // persists against the baseline the previous save advanced
        const section = makeSection();
        await section.init();
        section.input.theme = "dark";
        expect(await section.save()).toEqual({
            restart_required: false,
            server_hot_restart_needed: false
        });
        section.input.theme = "light";
        expect(await section.save()).toEqual({
            restart_required: false,
            server_hot_restart_needed: false
        });
    });

    it("validation throws field messages without persistence", async () => {
        // GIVEN a validator that rejects the edited theme
        // WHEN save runs THEN field messages throw and nothing persists
        const section = makeSection({
            validate: (input) => (input.theme === "bad" ? { theme: "invalid" } : {})
        });
        await section.init();
        section.input.theme = "bad";
        await expect(section.save()).rejects.toEqual(["invalid"]);
        expect(mockedSetAppConfig).not.toHaveBeenCalled();
    });

    it("live field is excluded from pending and from patch", async () => {
        // GIVEN a live-applied locale field WHEN it is edited THEN
        // it neither pends nor enters the saved patch
        const section = makeSection({ live: ["locale"] });
        await section.init();
        section.input.locale = "fr-FR";
        expect(section.hasPendingChanges).toBe(false);
        const result = await section.save();
        expect(result).toBe(false);
        expect(mockedSetAppConfig).not.toHaveBeenCalled();
        section.input.theme = "dark";
        section.input.locale = "fr-FR";
        const result2 = await section.save();
        expect(result2).toEqual({ restart_required: false, server_hot_restart_needed: false });
        const patch = mockedSetAppConfig.mock.calls[0][0] as Operation[];
        expect(patch.some((op) => op.path.includes("locale"))).toBe(false);
    });

    it("normalize runs before validation and direct save persists the prepared value", async () => {
        // GIVEN a section that appends a trailing slash during preparation
        const section = makeSection({
            normalize: (input) => ({
                ...input,
                theme: input.theme.endsWith("/") ? input.theme : `${input.theme}/`
            })
        });
        await section.init();

        // WHEN the user edits the value and saves directly
        section.input.theme = "dark";
        const result = await section.save();

        // THEN the prepared value is persisted and reflected in both states
        expect(result).toEqual({ restart_required: false, server_hot_restart_needed: false });
        const patch = mockedSetAppConfig.mock.calls[0][0] as Operation[];
        expect(
            patch.some(
                (op) => op.path.endsWith("/theme") && "value" in op && op.value === "dark/"
            )
        ).toBe(true);
        expect(section.input.theme).toBe("dark/");
        expect(section.baselineInput.theme).toBe("dark/");
        expect(section.hasPendingChanges).toBe(false);
    });

    it("normalize-to-baseline no-op clears pending without a write", async () => {
        // GIVEN a baseline value and an input that normalizes back to it
        const section = makeSection({
            normalize: (input) => ({ ...input, theme: "light" })
        });
        await section.init();
        section.input.theme = "dark";

        // WHEN saved THEN no patch is written and pending clears
        const result = await section.save();

        expect(result).toBe(false);
        expect(mockedSetAppConfig).not.toHaveBeenCalled();
        expect(section.input.theme).toBe("light");
        expect(section.baselineInput.theme).toBe("light");
        expect(section.hasPendingChanges).toBe(false);
    });

    it("async normalize and validate hooks run on save", async () => {
        // GIVEN async hooks as used by a backend-backed field check
        const section = makeSection({
            normalize: async (input) => ({
                ...input,
                theme: input.theme.endsWith("/") ? input.theme : `${input.theme}/`
            }),
            validate: async (input) =>
                input.theme.startsWith("bad") ? { theme: "invalid" } : {}
        });
        await section.init();

        // WHEN a valid value is saved THEN the async preparation persists
        section.input.theme = "dark";
        expect(await section.save()).toEqual({
            restart_required: false,
            server_hot_restart_needed: false
        });
        expect(section.input.theme).toBe("dark/");

        // AND an invalid value is rejected by the async gate without a write
        section.input.theme = "bad";
        await expect(section.save()).rejects.toEqual(["invalid"]);
    });

    it("edits made during persistence stay pending against the advanced baseline", async () => {
        // GIVEN a deferred persistence call
        let resolveWrite: ((value: ConfigUpdateResult) => void) | undefined;
        mockedSetAppConfig.mockImplementation(
            () =>
                new Promise<ConfigUpdateResult>((resolve) => {
                    resolveWrite = resolve;
                })
        );
        const section = makeSection();
        await section.init();
        section.input.theme = "dark";

        // WHEN the user edits during the await
        const saving = section.save();
        section.input.theme = "light";
        resolveWrite?.({ restart_required: false, server_hot_restart_needed: false });
        await saving;

        // THEN the newer edit remains pending against the saved baseline
        expect(section.baselineInput.theme).toBe("dark");
        expect(section.input.theme).toBe("light");
        expect(section.hasPendingChanges).toBe(true);
    });

    it("commitLive advances baseline so field stays non-pending and excluded", async () => {
        // GIVEN a live field committed through commitLive WHEN a
        // later save runs THEN the field stays out of the patch
        const section = makeSection({ live: ["locale"] });
        await section.init();
        section.commitLive("locale", "fr-FR");
        expect(section.input.locale).toBe("fr-FR");
        expect(section.baselineInput.locale).toBe("fr-FR");
        expect(section.hasPendingChanges).toBe(false);
        section.input.theme = "dark";
        const result = await section.save();
        expect(result).toEqual({ restart_required: false, server_hot_restart_needed: false });
        const patch = mockedSetAppConfig.mock.calls[0][0] as Operation[];
        expect(patch.some((op: Operation) => op.path.includes("locale"))).toBe(false);
    });
});
