import type { BackupManagerSessionState } from "./types/gen/BackupManagerSessionState";
import type { ManagerOperationPhase } from "./types/gen/ManagerOperationPhase";

const TERMINAL_PHASES: ReadonlySet<ManagerOperationPhase> = new Set([
    "idle",
    "succeeded",
    "rolledBack",
    "failed",
    "cancelled",
    "critical"
]);

export function isActivePhase(phase: ManagerOperationPhase | null | undefined): boolean {
    return phase !== null && phase !== undefined && !TERMINAL_PHASES.has(phase);
}

/**
 * Merge an incoming session snapshot into the current one.
 * Revisions increase on every backend mutation, so a stale poll
 * can never regress past a newer event (or vice versa).
 */
export function mergeSessionState(
    current: BackupManagerSessionState | null,
    incoming: BackupManagerSessionState
): BackupManagerSessionState {
    if (current === null) {
        return incoming;
    }
    return Number(incoming.revision) >= Number(current.revision) ? incoming : current;
}

/** Funnel phases in display order, for the progress stepper. */
export const PHASE_ORDER: readonly ManagerOperationPhase[] = [
    "stopping",
    "creating",
    "restoring",
    "starting",
    "verifying",
    "deleting"
];
