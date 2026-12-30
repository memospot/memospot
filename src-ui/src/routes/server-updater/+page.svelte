<script lang="ts">
import { listen } from "@tauri-apps/api/event";
import { ask } from "@tauri-apps/plugin-dialog";
import { onMount } from "svelte";
import { Button } from "#lib/components/ui/button";
import { m } from "#lib/i18n";
import {
    bundledDrift,
    formatBytes,
    formatElapsed,
    isActivePhase,
    isPrereleaseTag,
    mergeSessionState,
    PHASE_ORDER,
    progressPercent,
    relationFor
} from "#lib/serverUpdater";
import {
    adoptBundledServer,
    cancelServerUpdaterInstall,
    confirmServerUpdaterUnverified,
    getServerUpdaterState,
    listServerUpdaterReleases,
    openBackupManager,
    recoverServerUpdater,
    resolveServerUpdaterAsset,
    rollbackServerUpdater,
    setServerUpdaterGlob,
    setServerUpdaterSource,
    startServerUpdaterInstall
} from "#lib/tauri";
import type { OperationPhase } from "#lib/types/gen/OperationPhase";
import type { ReleaseListEntry } from "#lib/types/gen/ReleaseListEntry";
import type { ResolveAssetResult } from "#lib/types/gen/ResolveAssetResult";
import type { ServerUpdaterState } from "#lib/types/gen/ServerUpdaterState";
import type { SessionState } from "#lib/types/gen/SessionState";

const PRESET_MEMOSPOT = "memospot/memos-builds";
const PRESET_UPSTREAM = "usememos/memos";
const PRESET_CUSTOM = "custom";

let updaterState = $state<ServerUpdaterState | null>(null);
let session = $state<SessionState | null>(null);
let releases = $state<ReleaseListEntry[]>([]);
let releasesPage = $state(1);
let releasesExhausted = $state(false);
let loadingReleases = $state(false);
let selectedTag = $state<string | null>(null);
let resolved = $state<ResolveAssetResult | null>(null);
let chosenAsset = $state<string | null>(null);
let resolving = $state(false);
let sourcePreset = $state(PRESET_MEMOSPOT);
let customSource = $state("");
let sourceError = $state<string | null>(null);
let globText = $state("");
let actionError = $state<string | null>(null);
let formDirty = $state(false);
let selfManagementOptedIn = $state(false);
let selfManagementOptInInitialized = false;
let resolveGeneration = 0;
let loadGeneration = 0;
let startedAt = $state<number | null>(null);
let now = $state(Date.now());

const activeSession = $derived(session ?? updaterState?.activeOperation ?? null);
const phase = $derived(activeSession?.phase ?? null);
const busy = $derived(isActivePhase(phase));
// Adopt never downloads, so its stepper omits the download steps
// instead of showing them as permanently inactive pills.
const phaseSteps = $derived(
    activeSession?.kind === "adopt"
        ? PHASE_ORDER.filter(
              (step) =>
                  step !== "downloading" &&
                  step !== "awaitingConfirmation" &&
                  step !== "extracting"
          )
        : PHASE_ORDER
);
const percent = $derived(progressPercent(activeSession));
const globEdited = $derived(globText.trim().length > 0);
const versionControlsDisabled = $derived(!selfManagementOptedIn);

function effectiveSource(): string {
    return sourcePreset === PRESET_CUSTOM ? customSource.trim() : sourcePreset;
}

function phaseLabel(value: OperationPhase): string {
    switch (value) {
        case "downloading":
            return m.serverUpdaterPhaseDownloading();
        case "awaitingConfirmation":
            return m.serverUpdaterPhaseAwaitingConfirmation();
        case "extracting":
            return m.serverUpdaterPhaseExtracting();
        case "stopping":
            return m.serverUpdaterPhaseStopping();
        case "backingUp":
            return m.serverUpdaterPhaseBackingUp();
        case "swapping":
            return m.serverUpdaterPhaseSwapping();
        case "starting":
            return m.serverUpdaterPhaseStarting();
        case "healthChecking":
            return m.serverUpdaterPhaseHealthChecking();
        case "rollingBack":
            return m.serverUpdaterPhaseRollingBack();
        case "recovering":
            return m.serverUpdaterPhaseRecovering();
        case "cancelled":
            return m.serverUpdaterCancelledTitle();
        default:
            return "";
    }
}

async function refreshState(syncForm = true, deriveOptIn = false) {
    try {
        const state = await getServerUpdaterState();
        updaterState = state;
        if (deriveOptIn || !selfManagementOptInInitialized) {
            selfManagementOptInInitialized = true;
            // An override or custom binary path already means the user
            // manages the version themselves, so no setting is stored.
            selfManagementOptedIn = state.current.binaryOrigin !== "bundled";
        }
        if (state.activeOperation !== null) {
            session = mergeSessionState(session, state.activeOperation);
        }
        // Never clobber typed-but-uncommitted form input: focus
        // and terminal-event refreshes preserve in-progress edits.
        if (syncForm) {
            if (
                state.preferences.source === PRESET_MEMOSPOT ||
                state.preferences.source === PRESET_UPSTREAM
            ) {
                sourcePreset = state.preferences.source;
            } else {
                sourcePreset = PRESET_CUSTOM;
                customSource = state.preferences.source;
            }
            globText = state.preferences.globOverride ?? "";
        }
    } catch (err) {
        actionError = String(err);
    }
}

async function loadReleases(reset: boolean) {
    if (loadingReleases && !reset) return;
    const generation = ++loadGeneration;
    if (reset) {
        // A new source/load invalidates the previous selection
        // immediately, not only when the response lands.
        selectedTag = null;
        resolved = null;
        chosenAsset = null;
    }
    loadingReleases = true;
    try {
        const page = reset ? 1 : releasesPage + 1;
        const result = await listServerUpdaterReleases(effectiveSource(), page);
        if (generation !== loadGeneration) return;
        const incoming = result.releases;
        if (reset) {
            releases = incoming;
            selectedTag = null;
            resolved = null;
            chosenAsset = null;
        } else {
            const seen = new Set(releases.map((release) => release.tag));
            releases = [...releases, ...incoming.filter((release) => !seen.has(release.tag))];
        }
        releasesPage = page;
        releasesExhausted = incoming.length === 0;
        sourceError = null;
    } catch (err) {
        if (generation !== loadGeneration) return;
        sourceError = String(err);
        if (reset) {
            releases = [];
            releasesExhausted = true;
        }
    } finally {
        if (generation === loadGeneration) {
            loadingReleases = false;
        }
    }
}

async function resolveSelected() {
    if (selectedTag === null) return;
    const generation = ++resolveGeneration;
    resolved = null;
    chosenAsset = null;
    resolving = true;
    try {
        const result = await resolveServerUpdaterAsset(
            effectiveSource(),
            selectedTag,
            globEdited ? globText.trim() : null
        );
        if (generation !== resolveGeneration) return;
        resolved = result;
        chosenAsset = result.matches.length === 1 ? (result.matches[0]?.name ?? null) : null;
        sourceError = null;
    } catch (err) {
        if (generation !== resolveGeneration) return;
        resolved = null;
        chosenAsset = null;
        sourceError = String(err);
    } finally {
        if (generation === resolveGeneration) {
            resolving = false;
        }
    }
}

async function persistSource(slug: string) {
    // Known race: rapid source changes persist concurrently with
    // no generation guard, so a stale completion can overwrite
    // globText and reload releases for the current source. It
    // self-heals on the next source change; guard or serialize
    // persists during the UI polishing pass.
    try {
        const preferences = await setServerUpdaterSource(slug);
        globText = preferences.globOverride ?? "";
        formDirty = false;
        sourceError = null;
        await loadReleases(true);
    } catch (err) {
        sourceError = String(err);
    }
}

/** Synchronously invalidate in-flight loads and prior selection. */
function invalidateSourceState() {
    loadGeneration += 1;
    resolveGeneration += 1;
    loadingReleases = false;
    resolving = false;
    releases = [];
    releasesExhausted = true;
    selectedTag = null;
    resolved = null;
    chosenAsset = null;
    sourceError = null;
}

async function handlePresetChange() {
    invalidateSourceState();
    if (sourcePreset === PRESET_CUSTOM) {
        if (customSource.trim().length > 0) {
            await persistSource(customSource.trim());
        } else {
            releases = [];
            releasesExhausted = true;
        }
        return;
    }
    await persistSource(sourcePreset);
}

async function handleCustomSourceChange() {
    invalidateSourceState();
    if (customSource.trim().length === 0) {
        releases = [];
        releasesExhausted = true;
        sourceError = null;
        return;
    }
    await persistSource(customSource.trim());
}

async function handleGlobChange() {
    try {
        await setServerUpdaterGlob(effectiveSource(), globEdited ? globText.trim() : null);
        formDirty = false;
    } catch (err) {
        actionError = String(err);
    }
    await resolveSelected();
}

async function resetGlob() {
    globText = "";
    await handleGlobChange();
}

const installDisabledReason = $derived.by((): string | null => {
    if (busy) return m.serverUpdaterBusy();
    if (!selfManagementOptedIn) return m.serverUpdaterSelfManagedOptInRequired();
    const disabled = updaterState?.disabledReason ?? null;
    if (disabled === "binaryPathSet") return m.serverUpdaterDisabledBinaryPath();
    if (disabled === "remoteTarget") return m.serverUpdaterDisabledRemote();
    if (disabled === "recoveryRequired") return m.serverUpdaterDisabledRecovery();
    if (selectedTag === null) return m.serverUpdaterSelectRelease();
    if (chosenAsset === null) return m.serverUpdaterSelectAsset();
    return null;
});

async function confirmInstall(): Promise<boolean> {
    const entry = releases.find((release) => release.tag === selectedTag);
    const current = updaterState?.current.version ?? null;
    if (entry?.prerelease) {
        const ok = await ask(m.serverUpdaterPrereleaseConfirmMessage({ tag: entry.tag }), {
            title: m.serverUpdaterPrereleaseConfirmTitle(),
            kind: "warning"
        });
        if (!ok) return false;
    }
    const relation =
        entry !== undefined ? (relationFor(current, entry.tag) ?? entry.relation) : null;
    if (entry !== undefined && relation === "older" && current !== null) {
        const ok = await ask(
            m.serverUpdaterDowngradeConfirmMessage({ tag: entry.tag, current }),
            { title: m.serverUpdaterDowngradeConfirmTitle(), kind: "warning" }
        );
        if (!ok) return false;
    }
    return true;
}

async function handleInstall() {
    if (selectedTag === null || chosenAsset === null) return;
    const assetSize = Number(
        resolved?.matches.find((asset) => asset.name === chosenAsset)?.size ?? 0
    );
    if (!(await confirmInstall())) return;
    try {
        actionError = null;
        await startServerUpdaterInstall(
            effectiveSource(),
            selectedTag,
            chosenAsset,
            assetSize,
            globEdited ? globText.trim() : null
        );
        await refreshState(!formDirty);
    } catch (err) {
        actionError = String(err);
    }
}

const driftCopy = $derived.by((): string | null => {
    const currentInfo = updaterState?.current;
    if (currentInfo === undefined) return null;
    const drift = bundledDrift(currentInfo);
    if (drift === null) return null;
    const bundled = currentInfo.bundledVersion ?? "";
    const current = currentInfo.version ?? "";
    switch (drift) {
        case "overrideBehind":
            return m.serverUpdaterDriftOverrideBehind({ bundled, current });
        case "overrideAhead":
            return m.serverUpdaterDriftOverrideAhead({ bundled, current });
        case "overrideEqual":
            return m.serverUpdaterDriftOverrideEqual({ bundled });
        case "explicitBehind":
            return m.serverUpdaterDriftExplicitBehind({ bundled, current });
        case "explicitAhead":
            return m.serverUpdaterDriftExplicitAhead({ bundled, current });
        case "explicitEqual":
            return m.serverUpdaterDriftExplicitEqual({ bundled });
        case "bundledRunningOlder":
            return m.serverUpdaterDriftBundledRunningOlder({ bundled, current });
        case "bundledRunningNewer":
            return m.serverUpdaterDriftBundledRunningNewer({ bundled, current });
    }
});

const adoptDisabledReason = $derived.by((): string | null => {
    const state = updaterState;
    if (state === null) return m.serverUpdaterAdoptUnknown();
    if (busy) return m.serverUpdaterBusy();
    if (!selfManagementOptedIn) return m.serverUpdaterSelfManagedOptInRequired();
    const disabled = state.disabledReason;
    if (disabled === "binaryPathSet") return m.serverUpdaterDisabledBinaryPath();
    if (disabled === "remoteTarget") return m.serverUpdaterDisabledRemote();
    if (disabled === "recoveryRequired") return m.serverUpdaterDisabledRecovery();
    if (
        state.current.binaryOrigin !== "override" ||
        state.current.brokenOverride ||
        state.current.targetKind !== "managed"
    ) {
        return m.serverUpdaterAdoptUnavailableBound();
    }
    if (
        state.current.version === null ||
        state.current.bundledVersion === null ||
        state.current.bundledRelation === "unknown"
    ) {
        return m.serverUpdaterAdoptUnknown();
    }
    return null;
});

async function handleAdopt() {
    const current = updaterState?.current;
    if (current === undefined || current.version === null || current.bundledVersion === null) {
        return;
    }
    const bundled = current.bundledVersion;
    const baseMessage = current.demoMode
        ? m.serverUpdaterAdoptDemoConfirmMessage({ current: current.version, bundled })
        : m.serverUpdaterAdoptConfirmMessage({ current: current.version, bundled });
    const baseOk = await ask(baseMessage, {
        title: m.serverUpdaterAdoptConfirmTitle(),
        kind: "warning"
    });
    if (!baseOk) return;
    if (isPrereleaseTag(bundled)) {
        const ok = await ask(m.serverUpdaterAdoptPrereleaseConfirmMessage({ tag: bundled }), {
            title: m.serverUpdaterAdoptPrereleaseConfirmTitle(),
            kind: "warning"
        });
        if (!ok) return;
    }
    if (current.bundledRelation === "older") {
        const ok = await ask(
            m.serverUpdaterAdoptDowngradeConfirmMessage({
                tag: bundled,
                current: current.version
            }),
            { title: m.serverUpdaterAdoptDowngradeConfirmTitle(), kind: "warning" }
        );
        if (!ok) return;
    }
    try {
        actionError = null;
        await adoptBundledServer(current.version, bundled);
        await refreshState(!formDirty);
    } catch (err) {
        actionError = String(err);
    }
}

async function handleRollback() {
    const backupId = updaterState?.latestBackup?.backupId ?? null;
    if (backupId === null) return;
    const ok = await ask(m.serverUpdaterRollbackConfirmMessage(), {
        title: m.serverUpdaterRollbackConfirmTitle(),
        kind: "warning"
    });
    if (!ok) return;
    try {
        actionError = null;
        await rollbackServerUpdater(backupId);
        await refreshState(!formDirty);
    } catch (err) {
        actionError = String(err);
    }
}

async function handleRecover() {
    try {
        actionError = null;
        await recoverServerUpdater();
        await refreshState(!formDirty);
    } catch (err) {
        actionError = String(err);
    }
}

onMount(() => {
    // Preferences first: the persisted source decides which
    // releases load, so the initial list must not race ahead of it.
    void (async () => {
        await refreshState(!formDirty);
        await loadReleases(true);
    })();
    const onFocus = () => void refreshState(!formDirty);
    window.addEventListener("focus", onFocus);
    let unlisten: (() => void) | null = null;
    let unlistenShown: (() => void) | null = null;
    void listen("server-updater-shown", () => {
        void refreshState(!formDirty, true);
    })
        .then((dispose) => {
            unlistenShown = dispose;
        })
        .catch(() => {
            // Not running in Tauri (browser preview): the first
            // refresh still derives the initial opt-in.
        });
    void listen<SessionState>("server-updater-state", (event) => {
        session = mergeSessionState(session, event.payload);
        if (!isActivePhase(session?.phase ?? null)) {
            void refreshState(!formDirty);
        }
    })
        .then((dispose) => {
            unlisten = dispose;
        })
        .catch(() => {
            // Not running in Tauri (browser preview): polling on
            // focus still works where invoke works.
        });
    return () => {
        window.removeEventListener("focus", onFocus);
        unlisten?.();
        unlistenShown?.();
    };
});

$effect(() => {
    if (busy) {
        if (startedAt === null) {
            startedAt = Date.now();
        }
        const id = setInterval(() => {
            now = Date.now();
        }, 500);
        return () => clearInterval(id);
    }
    startedAt = null;
});

const rollbackDisabled = $derived(
    busy ||
        versionControlsDisabled ||
        updaterState?.disabledReason != null ||
        !(updaterState?.latestBackup?.restorable ?? false)
);
</script>

<div class="container mx-auto max-w-3xl p-4">
  <h1 class="mb-4 text-xl font-semibold">{m.serverUpdaterTitle()}</h1>

  <section
    class="mb-4 rounded-xl border border-warning/60 bg-warning/10 p-3"
    aria-labelledby="self-managed-heading"
  >
    <h2 id="self-managed-heading" class="font-medium">{m.serverUpdaterSelfManagedTitle()}</h2>
    <p class="mt-1 text-sm">{m.serverUpdaterSelfManagedText()}</p>
    <label class="mt-2 flex items-center gap-2 text-sm">
      <input
        type="checkbox"
        bind:checked={selfManagementOptedIn}
        disabled={updaterState === null}
      />
      {m.serverUpdaterSelfManagedOptIn()}
    </label>
  </section>

  {#if actionError !== null}
    <p
      class="mb-3 rounded border border-destructive/50 bg-destructive/10 p-2 text-sm"
      role="alert"
    >
      {m.serverUpdaterError({ error: actionError })}
    </p>
  {/if}

  {#if updaterState?.recoveryRequired}
    <section
      class="mb-4 rounded-xl border border-warning/60 bg-warning/10 p-3"
      aria-labelledby="recovery-heading"
    >
      <h2 id="recovery-heading" class="font-medium">{m.serverUpdaterRecoveryTitle()}</h2>
      <p class="mt-1 text-sm">
        {
          updaterState.journal?.corrupt
          ? m.serverUpdaterRecoveryCorruptText()
          : m.serverUpdaterRecoveryText()
        }
      </p>
      {#if updaterState.journal !== null &&
    updaterState.journal !== undefined &&
    updaterState.journal.backupId !== ""}
        <p class="mt-1 text-sm font-mono">
          {updaterState.journal.backupId} · {updaterState.journal.targetTag} · port {
            updaterState.journal.port
          }
        </p>
      {/if}
      <Button class="mt-2" disabled={busy} onclick={() => void handleRecover()}>
        {m.serverUpdaterRecoverButton()}
      </Button>
    </section>
  {/if}

  <section class="mb-4 rounded-xl border bg-card p-3" aria-labelledby="current-heading">
    <h2 id="current-heading" class="font-medium">{m.serverUpdaterCurrentServer()}</h2>
    {#if updaterState !== null}
      <dl class="mt-2 grid grid-cols-[auto_1fr] gap-x-3 gap-y-1 text-sm">
        <dt>{m.serverUpdaterVersion()}</dt>
        <dd>
          {updaterState.current.version ?? m.serverUpdaterVersionUnknown()}
          ({
            updaterState.current.versionSource === "runtime"
            ? m.serverUpdaterVersionSourceRuntime()
            : updaterState.current.versionSource === "overrideRecord"
              ? m.serverUpdaterVersionSourceOverrideRecord()
              : m.serverUpdaterVersionSourceUnknown()
          })
        </dd>
        <dt>{m.serverUpdaterBundledVersion()}</dt>
        <dd>{updaterState.current.bundledVersion ?? m.serverUpdaterVersionUnknown()}</dd>
      </dl>
      <p class="mt-1 text-sm text-muted-foreground">
        {
          updaterState.current.binaryOrigin === "bundled"
          ? m.serverUpdaterBinaryBundled()
          : updaterState.current.binaryOrigin === "override"
            ? m.serverUpdaterBinaryOverride()
            : m.serverUpdaterBinaryExplicit()
        }
      </p>
      {#if updaterState.current.brokenOverride}
        <p class="mt-2 text-sm text-warning">{m.serverUpdaterBrokenOverride()}</p>
      {/if}
      {#if updaterState.current.binaryPathSet}
        <p class="mt-1 text-sm">{m.serverUpdaterBinaryPathSet()}</p>
      {:else if updaterState.current.targetKind === "remote"}
        <p class="mt-1 text-sm">{m.serverUpdaterRemoteTarget()}</p>
      {/if}
      {#if updaterState.current.demoMode}
        <p class="mt-1 text-sm">{m.serverUpdaterDemoMode()}</p>
      {/if}
      {#if driftCopy !== null}
        <p class="mt-1 text-sm text-muted-foreground">{driftCopy}</p>
      {/if}
      {#if updaterState.current.binaryOrigin === "override"}
        <div class="mt-2 flex items-center gap-3">
          <Button disabled={adoptDisabledReason !== null} onclick={() => void handleAdopt()}>
            {m.serverUpdaterAdopt()}
          </Button>
          {#if adoptDisabledReason !== null}
            <p class="text-sm text-muted-foreground">{adoptDisabledReason}</p>
          {/if}
        </div>
      {/if}
      <Button
        class="mt-2"
        variant="secondary"
        onclick={() => openBackupManager().catch((err) => (actionError = String(err)))}
      >
        {m.backupManagerManageShort()}
      </Button>
    {:else}
      <p class="mt-1 text-sm">…</p>
    {/if}
  </section>

  <section class="mb-4 rounded-xl border bg-card p-3" aria-labelledby="source-heading">
    <h2 id="source-heading" class="font-medium">{m.serverUpdaterSource()}</h2>
    <div class="mt-2 flex flex-col gap-2">
      <label class="text-sm" for="source-preset">{m.serverUpdaterSource()}</label>
      <select
        id="source-preset"
        class="w-full rounded border bg-background p-2 text-sm"
        disabled={versionControlsDisabled}
        value={sourcePreset}
        onchange={(event) => {
            sourcePreset = event.currentTarget.value;
            void handlePresetChange();
        }}
      >
        <option value={PRESET_MEMOSPOT}>{m.serverUpdaterPresetMemospotBuilds()}</option>
        <option value={PRESET_UPSTREAM}>{m.serverUpdaterPresetUpstream()}</option>
        <option value={PRESET_CUSTOM}>{m.serverUpdaterPresetCustom()}</option>
      </select>
      {#if sourcePreset === PRESET_CUSTOM}
        <label class="text-sm" for="source-custom">{m.serverUpdaterCustomSource()}</label>
        <input
          id="source-custom"
          class="w-full rounded border bg-background p-2 font-mono text-sm"
          disabled={versionControlsDisabled}
          bind:value={customSource}
          oninput={() => {
              formDirty = true;
          }}
          onchange={() => void handleCustomSourceChange()}
          placeholder="owner/repo"
        />
        <p class="text-sm text-warning">{m.serverUpdaterCustomSourceNotice()}</p>
      {/if}
      {#if sourceError !== null}
        <p class="text-sm text-destructive" role="alert">
          {m.serverUpdaterError({ error: sourceError })}
        </p>
      {/if}
    </div>
  </section>

  <section class="mb-4 rounded-xl border bg-card p-3" aria-labelledby="releases-heading">
    <h2 id="releases-heading" class="font-medium">{m.serverUpdaterReleases()}</h2>
    <ul class="mt-2 flex flex-col gap-1" aria-label={m.serverUpdaterReleases()}>
      {#each releases as release (release.tag)}
        {@const relation = relationFor(updaterState?.current.version, release.tag) ?? release.relation}
        <li>
          <button
            type="button"
            class="
              flex w-full flex-wrap items-center gap-2 rounded border p-2 text-left text-sm {selectedTag ===
              release.tag
              ? 'border-primary bg-primary/10'
              : 'border-transparent'}
            "
            disabled={versionControlsDisabled}
            aria-pressed={selectedTag === release.tag}
            onclick={() => {
                selectedTag = release.tag;
                void resolveSelected();
            }}
          >
            <span class="font-mono font-medium">{release.tag}</span>
            {#if release.publishedAt}
              <span class="text-muted-foreground">{release.publishedAt.slice(0, 10)}</span>
            {/if}
            {#if release.prerelease}
              <span class="rounded bg-secondary px-1 text-xs">{
                m.serverUpdaterPrerelease()
              }</span>
            {/if}
            {#if relation === "current"}
              <span class="rounded bg-primary/20 px-1 text-xs">{
                m.serverUpdaterReleaseCurrent()
              }</span>
            {:else if relation === "newer"}
              <span class="rounded bg-secondary px-1 text-xs">{
                m.serverUpdaterReleaseNewer()
              }</span>
            {:else if relation === "older"}
              <span class="rounded bg-secondary px-1 text-xs">{
                m.serverUpdaterReleaseOlder()
              }</span>
            {/if}
          </button>
        </li>
      {/each}
    </ul>
    {#if releases.length === 0 && !loadingReleases}
      <p class="mt-2 text-sm text-muted-foreground">{m.serverUpdaterNoReleases()}</p>
    {/if}
    {#if !releasesExhausted}
      <Button
        class="mt-2"
        variant="secondary"
        disabled={loadingReleases}
        onclick={() => void loadReleases(false)}
      >
        {m.serverUpdaterLoadMore()}
      </Button>
    {/if}

    <div class="mt-4 flex flex-col gap-1">
      <label class="text-sm" for="asset-glob">{m.serverUpdaterGlob()}</label>
      <div class="flex gap-2">
        <input
          id="asset-glob"
          class="w-full rounded border bg-background p-2 font-mono text-sm"
          disabled={versionControlsDisabled}
          bind:value={globText}
          oninput={() => {
              formDirty = true;
          }}
          onchange={() => void handleGlobChange()}
          placeholder="memos-*-linux-*.tar.gz"
        />
        {#if globEdited}
          <Button
            variant="secondary"
            disabled={versionControlsDisabled}
            onclick={() => void resetGlob()}
          >
            {m.serverUpdaterGlobReset()}
          </Button>
        {/if}
      </div>
      <p class="text-xs text-muted-foreground">{m.serverUpdaterGlobAutoHint()}</p>
    </div>

    <div class="mt-3" aria-live="polite">
      {#if resolving}
        <p class="text-sm">…</p>
      {:else if selectedTag === null}
        <p class="text-sm text-muted-foreground">{m.serverUpdaterResolveHint()}</p>
      {:else if resolved !== null && resolved.matches.length === 0}
        <p class="text-sm text-destructive" role="alert">{m.serverUpdaterNoMatches()}</p>
        <ul class="mt-1 flex flex-col gap-0.5 font-mono text-xs">
          {#each resolved.availableAssets as asset (asset.name)}
            <li>{asset.name} · {formatBytes(asset.size)}</li>
          {/each}
        </ul>
      {:else if resolved !== null && resolved.matches.length > 1}
        <p class="text-sm">{m.serverUpdaterPickAsset()}</p>
        <ul class="mt-1 flex flex-col gap-1">
          {#each resolved.matches as asset (asset.name)}
            <li>
              <label class="flex items-center gap-2 text-sm">
                <input
                  type="radio"
                  name="asset-choice"
                  value={asset.name}
                  disabled={versionControlsDisabled}
                  checked={chosenAsset === asset.name}
                  onchange={() => {
                      chosenAsset = asset.name;
                  }}
                />
                <span class="font-mono">{asset.name}</span>
                <span class="text-muted-foreground">{formatBytes(asset.size)}</span>
              </label>
            </li>
          {/each}
        </ul>
      {:else if resolved !== null && resolved.matches.length === 1}
        <p class="text-sm">
          {m.serverUpdaterSingleAsset()}
          <span class="font-mono">{resolved.matches[0]?.name}</span>
          · {formatBytes(resolved.matches[0]?.size ?? 0)}
        </p>
      {/if}
    </div>

    <div class="mt-3 flex items-center gap-3">
      <Button disabled={installDisabledReason !== null} onclick={() => void handleInstall()}>
        {m.serverUpdaterInstall()}
      </Button>
      {#if installDisabledReason !== null}
        <p class="text-sm text-muted-foreground">{installDisabledReason}</p>
      {/if}
    </div>
  </section>

  {#if busy && activeSession !== null && activeSession.kind !== null}
    <section class="mb-4 rounded-xl border bg-card p-3" aria-labelledby="progress-heading">
      <h2 id="progress-heading" class="font-medium">{m.serverUpdaterProgress()}</h2>
      <ol class="mt-2 flex flex-wrap gap-1" aria-label={m.serverUpdaterProgress()}>
        {#each phaseSteps as stepPhase (stepPhase)}
          <li
            class="
              rounded px-1.5 py-0.5 text-xs {phase === stepPhase
              ? 'bg-primary text-primary-foreground'
              : 'bg-secondary'}
            "
            aria-current={phase === stepPhase ? "step" : undefined}
          >
            {phaseLabel(stepPhase)}
          </li>
        {/each}
      </ol>
      <div
        class="mt-3 h-3 w-full overflow-hidden rounded bg-secondary"
        role="progressbar"
        aria-labelledby="progress-heading"
        aria-valuemin={0}
        aria-valuemax={100}
        aria-valuenow={percent === null ? undefined : Math.round(percent)}
        aria-busy={busy}
      >
        <div
          class="h-full bg-primary transition-[width]"
          style={`width: ${percent === null ? (busy ? 100 : 0) : percent}%`}
        >
        </div>
      </div>
      <p class="mt-1 text-sm">
        {phaseLabel(phase ?? "idle")}
        {#if Number(activeSession.totalBytes) > 0}
          · {formatBytes(activeSession.receivedBytes)} / {formatBytes(activeSession.totalBytes)}
        {/if}
        {#if busy && startedAt !== null}
          · {m.serverUpdaterElapsed()}: {formatElapsed(now - startedAt)}
        {/if}
      </p>
      {#if activeSession.awaitingConfirmation}
        <div class="mt-2 rounded border border-warning/60 bg-warning/10 p-2">
          <p class="text-sm">{m.serverUpdaterConfirmUnverifiedText()}</p>
          <Button
            class="mt-1"
            onclick={() => void confirmServerUpdaterUnverified().catch((err) => (actionError = String(err)))}
          >
            {m.serverUpdaterConfirmUnverifiedButton()}
          </Button>
        </div>
      {/if}
      {#if busy &&
    (activeSession?.kind === "install" || activeSession?.kind === "adopt") &&
    phase !== "rollingBack"}
        <Button
          class="mt-2"
          variant="secondary"
          onclick={() => void cancelServerUpdaterInstall().catch((err) => (actionError = String(err)))}
        >
          {m.serverUpdaterCancel()}
        </Button>
      {/if}
      {#if activeSession.error !== null}
        <p class="mt-2 text-sm" role="alert">{activeSession.error}</p>
      {/if}
      {#if activeSession.logLines.length > 0}
        <ul class="mt-2 flex flex-col gap-0.5 font-mono text-xs text-muted-foreground">
          {#each activeSession.logLines as line, index (index)}
            <li>{line}</li>
          {/each}
        </ul>
      {/if}
    </section>
  {/if}

  {#if phase === "succeeded" && activeSession?.kind === "recover"}
    <section class="mb-4 rounded-xl border border-success/50 bg-success/10 p-3" role="status">
      <h2 class="font-medium">{m.serverUpdaterRecoveredTitle()}</h2>
      <p class="mt-1 text-sm">
        {m.serverUpdaterRecoveredText({ backupId: activeSession?.resultBackupId ?? "" })}
      </p>
    </section>
  {:else if phase === "succeeded"}
    <section class="mb-4 rounded-xl border border-success/50 bg-success/10 p-3" role="status">
      <h2 class="font-medium">{m.serverUpdaterSucceededTitle()}</h2>
      <p class="mt-1 text-sm">
        {
          m.serverUpdaterSucceededText({
              version: activeSession?.resultVersion ?? "",
              backupId: activeSession?.resultBackupId ?? ""
          })
        }
      </p>
    </section>
  {:else if phase === "cancelled"}
    <section class="mb-4 rounded-xl border bg-card p-3" role="status">
      <h2 class="font-medium">{m.serverUpdaterCancelledTitle()}</h2>
      <p class="mt-1 text-sm">{m.serverUpdaterCancelledText()}</p>
    </section>
  {:else if phase === "rolledBack"}
    <section class="mb-4 rounded-xl border border-warning/60 bg-warning/10 p-3" role="status">
      <h2 class="font-medium">{m.serverUpdaterRolledBackTitle()}</h2>
      {#if activeSession?.error}
        <p class="mt-1 text-sm">{activeSession.error}</p>
      {/if}
    </section>
  {:else if phase === "failed"}
    <section
      class="mb-4 rounded-xl border border-destructive/50 bg-destructive/10 p-3"
      role="alert"
    >
      <h2 class="font-medium">{m.serverUpdaterFailedTitle()}</h2>
      {#if activeSession?.error}
        <p class="mt-1 text-sm">{m.serverUpdaterError({ error: activeSession.error })}</p>
      {/if}
    </section>
  {:else if phase === "critical"}
    <section
      class="mb-4 rounded-xl border border-destructive/50 bg-destructive/10 p-3"
      role="alert"
    >
      <h2 class="font-medium">{m.serverUpdaterCriticalTitle()}</h2>
      {#if activeSession?.error}
        <p class="mt-1 text-sm">{m.serverUpdaterError({ error: activeSession.error })}</p>
      {/if}
    </section>
  {/if}

  <section class="rounded-xl border bg-card p-3" aria-labelledby="backup-heading">
    <h2 id="backup-heading" class="font-medium">{m.serverUpdaterLatestBackup()}</h2>
    {#if updaterState?.latestBackup}
      {@const backup = updaterState.latestBackup}
      <p class="mt-1 font-mono text-sm">{backup.backupId}</p>
      <p class="text-sm">
        {
          m.serverUpdaterBackupFromTo({
              from: backup.fromVersion ?? "—",
              to: backup.toVersion ?? "—"
          })
        }
        · {
          m.serverUpdaterBackupCreated({ createdAt: backup.createdAt.slice(0, 19).replace("T", " ") })
        }
      </p>
      {#if !backup.restorable}
        <p class="mt-1 text-sm text-warning">{m.serverUpdaterUnrestorable()}</p>
      {/if}
      <Button
        class="mt-2"
        variant="secondary"
        disabled={rollbackDisabled}
        onclick={() => void handleRollback()}
      >
        {m.serverUpdaterRollback()}
      </Button>
    {:else}
      <p class="mt-1 text-sm text-muted-foreground">{m.serverUpdaterNoBackup()}</p>
    {/if}
  </section>
</div>
