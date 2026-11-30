import type { RemoteUrlErrorKind } from "../../lib/types/gen/RemoteUrlErrorKind";
import type { ServerTarget } from "../../lib/types/gen/ServerTarget";

export type LoaderServerState =
    | { kind: "invalid"; display: string; reason: RemoteUrlErrorKind }
    | { kind: "managed"; url: string; isLocalhost: true }
    | { kind: "remote"; url: string; isLocalhost: false };

/**
 * Classify the backend server target for loader rendering.
 */
export function classifyServerTarget(target: ServerTarget): LoaderServerState {
    if (target.kind === "invalid") {
        return {
            kind: "invalid",
            display: target.display,
            reason: target.reason
        };
    }

    return target.kind === "managed"
        ? { kind: "managed", url: target.url, isLocalhost: true }
        : { kind: "remote", url: target.url, isLocalhost: false };
}
