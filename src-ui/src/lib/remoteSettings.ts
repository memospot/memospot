import { normalizeRemoteUrl } from "./remoteUrl";

export type RemoteSettingsInput = {
    remoteEnabled: boolean;
    remoteURL: string;
};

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
export function normalizeRemoteSettings<T extends RemoteSettingsInput>(
    input: T,
    baseline: Readonly<T>
): T {
    if (!input.remoteEnabled || !hasRemoteChanges(input, baseline)) {
        return input;
    }

    const result = normalizeRemoteUrl(input.remoteURL);
    return result.ok ? { ...input, remoteURL: result.url } : input;
}

/**
 * Whether the remote settings fields are valid for persistence.
 *
 * Unchanged or disabled remote settings are valid even when the stored URL is
 * malformed; this keeps unrelated saves and the disable-recovery path open.
 */
export function remoteSettingsIsValid(
    input: RemoteSettingsInput,
    baseline: Readonly<RemoteSettingsInput>
): boolean {
    if (!input.remoteEnabled || !hasRemoteChanges(input, baseline)) {
        return true;
    }

    return normalizeRemoteUrl(input.remoteURL).ok;
}
