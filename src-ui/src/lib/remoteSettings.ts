import type { RemoteUrlResult } from "./types/gen/RemoteUrlResult";

export type RemoteSettingsInput = {
    remoteEnabled: boolean;
    remoteURL: string;
};

/**
 * Backend adapter that derives the normalization result for a remote URL.
 *
 * The caller supplies the implementation at the system seam; this module
 * owns only the transition gating around it.
 */
export type RemoteUrlNormalizer = (rawUrl: string) => Promise<RemoteUrlResult>;

function hasRemoteChanges(
    input: RemoteSettingsInput,
    baseline: Readonly<RemoteSettingsInput>
): boolean {
    return (
        input.remoteEnabled !== baseline.remoteEnabled || input.remoteURL !== baseline.remoteURL
    );
}

/**
 * Prepare the remote settings fields for persistence.
 *
 * Only enabled remote settings that actually changed are normalized. Disabling
 * remote or editing an unrelated field leaves the stored URL untouched.
 */
export async function normalizeRemoteSettings<T extends RemoteSettingsInput>(
    input: T,
    baseline: Readonly<T>,
    normalizeRemoteUrl: RemoteUrlNormalizer
): Promise<T> {
    if (!input.remoteEnabled || !hasRemoteChanges(input, baseline)) {
        return input;
    }

    const result = await normalizeRemoteUrl(input.remoteURL);
    return result.kind === "valid" ? { ...input, remoteURL: result.url } : input;
}

/**
 * Whether the remote settings fields are valid for persistence.
 *
 * Unchanged or disabled remote settings are valid even when the stored URL is
 * malformed; this keeps unrelated saves and the disable-recovery path open.
 */
export async function remoteSettingsIsValid(
    input: RemoteSettingsInput,
    baseline: Readonly<RemoteSettingsInput>,
    normalizeRemoteUrl: RemoteUrlNormalizer
): Promise<boolean> {
    if (!input.remoteEnabled || !hasRemoteChanges(input, baseline)) {
        return true;
    }

    return (await normalizeRemoteUrl(input.remoteURL)).kind === "valid";
}
