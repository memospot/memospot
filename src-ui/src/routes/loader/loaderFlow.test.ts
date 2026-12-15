import { describe, expect, it } from "bun:test";
import type { ServerSpawnFailure } from "../../lib/types/gen/ServerSpawnFailure";
import type { ServerTarget } from "../../lib/types/gen/ServerTarget";
import {
    LOADER_MAX_RETRIES,
    type LoaderPorts,
    type LoaderState,
    runLoaderFlow,
    watchSpawnFailure
} from "./loaderFlow";

const RETRY_DELAYS = [300, 600, 900, 1200, 1500, 1800, 2100, 2400, 2700, 3000];

type FakeOptions = {
    env?: Record<string, string>;
    serverState?: ServerTarget | Error;
    spawnFailure?: Array<ServerSpawnFailure | null>;
    ping?: (attempt: number) => boolean | Error;
};

function expectedState(overrides: Partial<LoaderState> = {}): LoaderState {
    return {
        isError: false,
        isConnected: false,
        isLocalhost: false,
        isInvalidUrl: false,
        isInvalidBinary: false,
        isSpawnFailed: false,
        displayUrl: "",
        invalidReason: "invalid",
        spawnError: "",
        retries: 0,
        ...overrides
    };
}

function createFakes(options: FakeOptions = {}) {
    const record = {
        envNames: [] as string[],
        pingUrls: [] as string[],
        delays: [] as number[],
        redirects: [] as string[],
        loggedErrors: [] as Array<{ message: string; error: unknown }>,
        states: [] as LoaderState[]
    };
    let pingAttempt = 0;
    let spawnFailureCall = 0;

    const ports: LoaderPorts = {
        getEnv: async (name) => {
            record.envNames.push(name);
            return options.env?.[name] ?? "";
        },
        getServerState: async () => {
            const target = options.serverState ?? {
                kind: "managed",
                url: "http://localhost:5230/"
            };
            if (target instanceof Error) {
                throw target;
            }
            return target;
        },
        getSpawnFailure: async () => {
            const failures = options.spawnFailure;
            if (!failures || failures.length === 0) {
                return null;
            }
            const failure = failures[Math.min(spawnFailureCall, failures.length - 1)];
            spawnFailureCall += 1;
            return failure;
        },
        pingMemos: async (url) => {
            record.pingUrls.push(url);
            const result = options.ping?.(pingAttempt++) ?? true;
            if (result instanceof Error) {
                throw result;
            }
            return result;
        },
        sleep: async (delayMs) => {
            record.delays.push(delayMs);
        },
        redirect: (url) => {
            record.redirects.push(url);
        },
        logError: (message, error) => {
            record.loggedErrors.push({ message, error });
        }
    };

    return {
        record,
        ports,
        run: () =>
            runLoaderFlow(ports, {
                onStateChange: (state) => record.states.push(state)
            })
    };
}

describe("runLoaderFlow", () => {
    it("redirects to the normalized server URL after a successful ping", async () => {
        // GIVEN a managed server whose URL ends with a slash
        const { record, run } = createFakes({
            serverState: { kind: "managed", url: "http://localhost:5230/" }
        });

        // WHEN the loader flow runs
        const state = await run();

        // THEN it pings and redirects without the trailing slash
        expect(record.envNames).toEqual([
            "MEMOSPOT_NO_REDIRECT",
            "MEMOSPOT_DELAY_REDIRECT_SECS"
        ]);
        expect(record.pingUrls).toEqual(["http://localhost:5230"]);
        expect(record.delays).toEqual([]);
        expect(record.redirects).toEqual(["http://localhost:5230"]);
        expect(state).toEqual(
            expectedState({
                isConnected: true,
                isLocalhost: true,
                displayUrl: "localhost:5230"
            })
        );
    });

    it("redacts the scheme when displaying a remote URL", async () => {
        // GIVEN a remote HTTPS server
        const { record, run } = createFakes({
            serverState: { kind: "remote", url: "https://example.com/" }
        });

        // WHEN the loader flow runs
        const state = await run();

        // THEN the displayed URL has no scheme and the target is not localhost
        expect(record.redirects).toEqual(["https://example.com"]);
        expect(state).toEqual(
            expectedState({
                isConnected: true,
                displayUrl: "example.com"
            })
        );
    });

    it("retries with growing delays until the ping succeeds", async () => {
        // GIVEN a server that answers only on the third ping
        const { record, run } = createFakes({ ping: (attempt) => attempt >= 2 });

        // WHEN the loader flow runs
        await run();

        // THEN it waits 300ms then 600ms and publishes each retry for progress
        expect(record.delays).toEqual([300, 600]);
        expect(record.pingUrls).toHaveLength(3);
        expect(record.redirects).toEqual(["http://localhost:5230"]);
        expect(record.states).toEqual([
            expectedState({ isLocalhost: true, displayUrl: "localhost:5230" }),
            expectedState({ isLocalhost: true, displayUrl: "localhost:5230", retries: 1 }),
            expectedState({ isLocalhost: true, displayUrl: "localhost:5230", retries: 2 }),
            expectedState({
                isConnected: true,
                isLocalhost: true,
                displayUrl: "localhost:5230",
                retries: 2
            })
        ]);
    });

    it("reports an error after the retry budget is exhausted", async () => {
        // GIVEN a server that never answers
        const { record, run } = createFakes({ ping: () => false });

        // WHEN the loader flow runs
        const state = await run();

        // THEN every attempt waited with backoff and nothing redirected
        expect(record.pingUrls).toHaveLength(LOADER_MAX_RETRIES);
        expect(record.delays).toEqual(RETRY_DELAYS);
        expect(record.redirects).toEqual([]);
        expect(state).toEqual(
            expectedState({
                isError: true,
                isLocalhost: true,
                displayUrl: "localhost:5230",
                retries: LOADER_MAX_RETRIES
            })
        );
    });

    it("shows the invalid URL state without retrying", async () => {
        // GIVEN an invalid server target
        const { record, run } = createFakes({
            serverState: {
                kind: "invalid",
                display: "<invalid URL>",
                reason: "missingScheme"
            }
        });

        // WHEN the loader flow runs
        const state = await run();

        // THEN the redacted display and reason are kept and nothing is pinged
        expect(state).toEqual(
            expectedState({
                isError: true,
                isInvalidUrl: true,
                displayUrl: "<invalid URL>",
                invalidReason: "missingScheme"
            })
        );
        expect(record.pingUrls).toEqual([]);
        expect(record.delays).toEqual([]);
        expect(record.redirects).toEqual([]);
    });

    it("shows the invalid binary state without retrying", async () => {
        // GIVEN an invalid local binary target
        const { record, run } = createFakes({
            serverState: {
                kind: "invalidBinary",
                path: "/opt/memos/missing-memos"
            }
        });

        // WHEN the loader flow runs
        const state = await run();

        // THEN the configured path is kept and nothing is pinged
        expect(state).toEqual(
            expectedState({
                isError: true,
                isInvalidBinary: true,
                displayUrl: "/opt/memos/missing-memos"
            })
        );
        expect(record.pingUrls).toEqual([]);
        expect(record.delays).toEqual([]);
        expect(record.redirects).toEqual([]);
    });

    it("shows the spawn failure state without retrying", async () => {
        // GIVEN a recorded managed-server spawn failure
        const failure = {
            path: "/opt/memos/memos",
            error: "failed to spawn Memos server: Permission denied (os error 13)"
        };
        const { record, run } = createFakes({ spawnFailure: [failure] });

        // WHEN the loader flow runs
        const state = await run();

        // THEN the path and error are kept and no ping or retry runs
        expect(state).toEqual(
            expectedState({
                isError: true,
                isSpawnFailed: true,
                isLocalhost: true,
                displayUrl: failure.path,
                spawnError: failure.error
            })
        );
        expect(record.pingUrls).toEqual([]);
        expect(record.delays).toEqual([]);
        expect(record.redirects).toEqual([]);
    });

    it("stops retrying when a spawn failure appears later", async () => {
        // GIVEN a spawn failure recorded after the first ping fails
        const failure = {
            path: "/opt/memos/memos",
            error: "failed to spawn Memos server: Exec format error (os error 8)"
        };
        const { record, run } = createFakes({
            spawnFailure: [null, failure],
            ping: () => false
        });

        // WHEN the loader flow runs
        const state = await run();

        // THEN it reports the failure on the next attempt
        expect(state).toEqual(
            expectedState({
                isError: true,
                isSpawnFailed: true,
                isLocalhost: true,
                displayUrl: failure.path,
                spawnError: failure.error,
                retries: 1
            })
        );
        expect(record.pingUrls).toEqual(["http://localhost:5230"]);
        expect(record.delays).toEqual([300]);
        expect(record.redirects).toEqual([]);
    });

    it("watches for a spawn failure after the retry budget", async () => {
        // GIVEN a spawn failure that appears only after one empty poll
        const failure = {
            path: "/opt/memos/memos",
            error: "failed to spawn Memos server: Permission denied (os error 13)"
        };
        const { record, ports } = createFakes({ spawnFailure: [null, failure] });
        const applied: ServerSpawnFailure[] = [];

        // WHEN the post-budget watcher runs
        await watchSpawnFailure(ports, (value) => applied.push(value), { pollIntervalMs: 250 });

        // THEN it waits between polls and delivers the recorded failure
        expect(applied).toEqual([failure]);
        expect(record.delays).toEqual([250]);
        expect(record.loggedErrors).toEqual([]);
    });

    it("stops the spawn failure watcher when cancelled", async () => {
        // GIVEN a watcher cancelled after its first empty poll
        const { record, ports } = createFakes();
        const applied: ServerSpawnFailure[] = [];
        let checks = 0;

        // WHEN the watcher polls once and the interval elapses
        await watchSpawnFailure(ports, (value) => applied.push(value), {
            pollIntervalMs: 500,
            shouldContinue: () => {
                checks += 1;
                return checks <= 2;
            }
        });

        // THEN it stops without delivering a failure
        expect(applied).toEqual([]);
        expect(record.delays).toEqual([500]);
    });

    it("reports an error when the server state cannot be read", async () => {
        // GIVEN the backend rejects the server state request
        const failure = new Error("not running in Tauri");
        const { record, run } = createFakes({ serverState: failure });

        // WHEN the loader flow runs
        const state = await run();

        // THEN it logs the failure and reports an error without retrying
        expect(state).toEqual(expectedState({ isError: true }));
        expect(record.loggedErrors).toHaveLength(1);
        expect(record.loggedErrors[0]?.message).toBe("Failed to read server state:");
        expect(record.loggedErrors[0]?.error).toBe(failure);
    });

    it("skips pings and redirects when the no-redirect override is set", async () => {
        // GIVEN MEMOSPOT_NO_REDIRECT is enabled
        const { record, run } = createFakes({ env: { MEMOSPOT_NO_REDIRECT: "TRUE" } });

        // WHEN the loader flow runs
        const state = await run();

        // THEN it burns the retry budget without pinging or redirecting
        expect(record.pingUrls).toEqual([]);
        expect(record.delays).toEqual(RETRY_DELAYS);
        expect(record.redirects).toEqual([]);
        expect(state).toEqual(
            expectedState({
                isError: true,
                isLocalhost: true,
                displayUrl: "localhost:5230",
                retries: LOADER_MAX_RETRIES
            })
        );
    });

    it("waits for the delay redirect override before redirecting", async () => {
        // GIVEN MEMOSPOT_DELAY_REDIRECT_SECS is 2
        const { record, run } = createFakes({
            env: { MEMOSPOT_DELAY_REDIRECT_SECS: "2" }
        });

        // WHEN the loader flow runs
        const state = await run();

        // THEN it waits two seconds after the ping before redirecting
        expect(record.delays).toEqual([2000]);
        expect(record.redirects).toEqual(["http://localhost:5230"]);
        expect(state).toEqual(
            expectedState({
                isConnected: true,
                isLocalhost: true,
                displayUrl: "localhost:5230"
            })
        );
    });

    it("treats a rejected ping as a retryable attempt", async () => {
        // GIVEN the first ping rejects
        const { record, run } = createFakes({
            ping: (attempt) => (attempt === 0 ? new Error("ping failed") : true)
        });

        // WHEN the loader flow runs
        const state = await run();

        // THEN it waits once and redirects on the next attempt
        expect(record.delays).toEqual([300]);
        expect(record.redirects).toEqual(["http://localhost:5230"]);
        expect(state).toEqual(
            expectedState({
                isConnected: true,
                isLocalhost: true,
                displayUrl: "localhost:5230",
                retries: 1
            })
        );
    });
});
