import type { RemoteUrlErrorKind } from "../../lib/types/gen/RemoteUrlErrorKind";
import type { ServerSpawnFailure } from "../../lib/types/gen/ServerSpawnFailure";
import type { ServerTarget } from "../../lib/types/gen/ServerTarget";

/** Number of ping attempts before the loader gives up. */
export const LOADER_MAX_RETRIES = 10;

const RETRY_DELAY_MS = 300;

export type LoaderState = {
    isError: boolean;
    isConnected: boolean;
    isLocalhost: boolean;
    isInvalidUrl: boolean;
    isInvalidBinary: boolean;
    isSpawnFailed: boolean;
    displayUrl: string;
    invalidReason: RemoteUrlErrorKind;
    spawnError: string;
    retries: number;
};

/** Effects the loader flow needs from its host. */
export type LoaderPorts = {
    getEnv(name: string): Promise<string>;
    getServerState(): Promise<ServerTarget>;
    getSpawnFailure(): Promise<ServerSpawnFailure | null>;
    pingMemos(url: string): Promise<boolean>;
    sleep(delayMs: number): Promise<void>;
    redirect(url: string): void;
    logError(message: string, error: unknown): void;
};

export type LoaderFlowOptions = {
    /** Receives every state change so the page can render live progress. */
    onStateChange?: (state: LoaderState) => void;
};

export const INITIAL_LOADER_STATE: LoaderState = {
    isError: false,
    isConnected: false,
    isLocalhost: false,
    isInvalidUrl: false,
    isInvalidBinary: false,
    isSpawnFailed: false,
    displayUrl: "",
    invalidReason: "invalid",
    spawnError: "",
    retries: 0
};

type ClassifiedTarget =
    | { kind: "invalid"; display: string; reason: RemoteUrlErrorKind }
    | { kind: "invalidBinary"; path: string }
    | { kind: "managed"; url: string; isLocalhost: true }
    | { kind: "remote"; url: string; isLocalhost: false };

function classifyServerTarget(target: ServerTarget): ClassifiedTarget {
    if (target.kind === "invalid") {
        return {
            kind: "invalid",
            display: target.display,
            reason: target.reason
        };
    }
    if (target.kind === "invalidBinary") {
        return { kind: "invalidBinary", path: target.path };
    }

    return target.kind === "managed"
        ? { kind: "managed", url: target.url, isLocalhost: true }
        : { kind: "remote", url: target.url, isLocalhost: false };
}

function redactUrl(url: string): string {
    return url.replace("http://", "").replace("https://", "") || "_URL_";
}

/** Apply a recorded spawn failure to the loader state. */
export function withSpawnFailure(state: LoaderState, failure: ServerSpawnFailure): LoaderState {
    return {
        ...state,
        isError: true,
        isSpawnFailed: true,
        displayUrl: failure.path,
        spawnError: failure.error
    };
}

export type SpawnFailureWatchPorts = Pick<
    LoaderPorts,
    "getSpawnFailure" | "sleep" | "logError"
>;

export type SpawnFailureWatchOptions = {
    pollIntervalMs?: number;
    shouldContinue?: () => boolean;
};

async function readSpawnFailure(
    ports: SpawnFailureWatchPorts
): Promise<ServerSpawnFailure | null> {
    return ports.getSpawnFailure().catch((error) => {
        ports.logError("Failed to read spawn failure:", error);
        return null;
    });
}

/**
 * Keep polling for a spawn failure recorded after the loader retry budget.
 *
 * Stops when a failure is delivered, when `shouldContinue` returns false,
 * or when polling is cancelled.
 */
export async function watchSpawnFailure(
    ports: SpawnFailureWatchPorts,
    onFailure: (failure: ServerSpawnFailure) => void,
    options: SpawnFailureWatchOptions = {}
): Promise<void> {
    const pollIntervalMs = options.pollIntervalMs ?? 1000;
    const shouldContinue = options.shouldContinue ?? (() => true);
    while (shouldContinue()) {
        const failure = await readSpawnFailure(ports);
        if (!shouldContinue()) {
            return;
        }
        if (failure) {
            onFailure(failure);
            return;
        }
        await ports.sleep(pollIntervalMs);
    }
}

/**
 * Drive the loader until the Memos server answers or the retry budget runs out.
 *
 * Honours the `MEMOSPOT_NO_REDIRECT` and `MEMOSPOT_DELAY_REDIRECT_SECS`
 * environment overrides, then redirects to the normalized server URL.
 * Every state change is published through `options.onStateChange`.
 */
export async function runLoaderFlow(
    ports: LoaderPorts,
    options: LoaderFlowOptions = {}
): Promise<LoaderState> {
    let state = { ...INITIAL_LOADER_STATE };
    const publish = (next: LoaderState): LoaderState => {
        state = next;
        options.onStateChange?.(state);
        return state;
    };

    const noRedirect = ["true", "on", "1"].includes(
        (await ports.getEnv("MEMOSPOT_NO_REDIRECT")).toLowerCase()
    );
    const delayRedirectSecs = Number.parseInt(
        (await ports.getEnv("MEMOSPOT_DELAY_REDIRECT_SECS")) ?? "0",
        10
    );

    const target = await ports
        .getServerState()
        .then(classifyServerTarget)
        .catch((error) => {
            ports.logError("Failed to read server state:", error);
            return null;
        });
    if (!target) {
        return publish({ ...state, isError: true });
    }
    if (target.kind === "invalid") {
        return publish({
            ...state,
            isError: true,
            isInvalidUrl: true,
            displayUrl: target.display,
            invalidReason: target.reason
        });
    }
    if (target.kind === "invalidBinary") {
        return publish({
            ...state,
            isError: true,
            isInvalidBinary: true,
            displayUrl: target.path
        });
    }

    const memosUrl = target.url.endsWith("/") ? target.url.slice(0, -1) : target.url;
    state = publish({
        ...state,
        isLocalhost: target.isLocalhost,
        displayUrl: redactUrl(memosUrl)
    });

    const checkSpawnFailure = async (): Promise<LoaderState | null> => {
        const failure = await readSpawnFailure(ports);
        if (!failure) {
            return null;
        }
        return publish(withSpawnFailure(state, failure));
    };

    for (let attempt = 0; attempt < LOADER_MAX_RETRIES; attempt++) {
        const failed = await checkSpawnFailure();
        if (failed) {
            return failed;
        }

        if (!noRedirect && (await ports.pingMemos(memosUrl).catch(() => false))) {
            state = publish({ ...state, isConnected: true });
            if (delayRedirectSecs) {
                await ports.sleep(delayRedirectSecs * 1000);
            }

            ports.redirect(memosUrl);
            return state;
        }

        await ports.sleep(RETRY_DELAY_MS * (attempt + 1));
        state = publish({ ...state, retries: attempt + 1 });
    }

    const failed = await checkSpawnFailure();
    if (failed) {
        return failed;
    }

    return publish({ ...state, isError: true });
}
