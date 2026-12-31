<script lang="ts">
import { listen } from "@tauri-apps/api/event";
import { ask } from "@tauri-apps/plugin-dialog";
import { onMount } from "svelte";
import { SvelteMap } from "svelte/reactivity";
import { Button } from "#lib/components/ui/button";
import { ChoiceList, ChoiceRow } from "#lib/components/ui/choice-list";
import {
    Select,
    SelectContent,
    SelectItem,
    SelectTrigger,
    SelectValue
} from "#lib/components/ui/select";
import { SettingToggle } from "#lib/components/ui/setting/index";
import { Switch } from "#lib/components/ui/switch";
import { m } from "#lib/i18n";
import { readReduceAnimation } from "#lib/reduceAnimation";
import {
    formatBytes,
    formatElapsed,
    isActivePhase,
    isPrereleaseTag,
    mergeSessionState,
    PHASE_ORDER,
    persistReleaseCache,
    progressPercent,
    RELEASE_CACHE_TTL_MS,
    readReleaseCache,
    relationFor,
    runningToBundledRelation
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
const PRESET_BUNDLED = "bundled";

const reduceAnimation = readReduceAnimation();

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
let customPattern = $state(false);
let showPrereleases = $state(false);
let actionError = $state<string | null>(null);
let formDirty = $state(false);
let selfManagementOptedIn = $state(false);
let selfManagementOptInInitialized = false;
let resolveGeneration = 0;
let loadGeneration = 0;
// Release lists are cached per source in webview storage with a
// five-minute TTL (see serverUpdater.ts), so reloading the window
// or revisiting a source never repeats a GitHub listing request
// inside the TTL.
const releaseCacheStorage = {
    getItem: (key: string) => localStorage.getItem(key),
    setItem: (key: string, value: string) => localStorage.setItem(key, value)
};
const releaseCache = new SvelteMap(readReleaseCache(releaseCacheStorage, Date.now()));

function persistCache() {
    persistReleaseCache(releaseCacheStorage, releaseCache);
}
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
const bundledSelected = $derived(sourcePreset === PRESET_BUNDLED);
const showBundledOption = $derived(
    updaterState !== null && bundledOptionAvailable(updaterState.current)
);
const bundledVersionLabel = $derived(
    updaterState?.current.bundledVersion ?? m.serverUpdaterVersionUnknown()
);
const bundledOptionLabel = $derived(
    m.serverUpdaterSourceBundled({ version: bundledVersionLabel })
);
const sourceItems = $derived([
    ...(showBundledOption ? [{ value: PRESET_BUNDLED, label: bundledOptionLabel }] : []),
    { value: PRESET_MEMOSPOT, label: m.serverUpdaterPresetMemospotBuilds() },
    { value: PRESET_UPSTREAM, label: m.serverUpdaterPresetUpstream() },
    { value: PRESET_CUSTOM, label: m.serverUpdaterPresetCustom() }
]);
const displayedReleases = $derived(
    showPrereleases ? releases : releases.filter((release) => !release.prerelease)
);
const pillOrigin = $derived.by((): string => {
    const info = updaterState?.current;
    if (info?.targetKind === "remote") return m.serverUpdaterRemoteTarget();
    if (info !== undefined && info.targetKind !== "managed") {
        return m.serverUpdaterVersionSourceUnknown();
    }
    switch (info?.binaryOrigin) {
        case "override":
            return m.serverUpdaterBinaryOverride();
        case "explicit":
            return m.serverUpdaterBinaryExplicit();
        default:
            return m.serverUpdaterBinaryBundled();
    }
});
const pillBundledSegment = $derived.by((): string | null => {
    const info = updaterState?.current;
    if (info === undefined) return null;
    const bundled = info.bundledVersion ?? m.serverUpdaterVersionUnknown();
    switch (runningToBundledRelation(info)) {
        case "older":
            return m.serverUpdaterDriftOlderThanBundled({ bundled });
        case "newer":
            return m.serverUpdaterDriftNewerThanBundled({ bundled });
        case "equal":
            return m.serverUpdaterDriftMatchesBundled({ bundled });
        default:
            return info.bundledVersion === null
                ? m.serverUpdaterBundledUnknown()
                : m.serverUpdaterBundledNamed({ bundled });
    }
});
const remainingPhaseLabels = $derived.by((): string => {
    if (phase === null) return "";
    const index = phaseSteps.indexOf(phase);
    if (index < 0) return "";
    return phaseSteps
        .slice(index + 1)
        .filter(
            (step) =>
                step !== "awaitingConfirmation" &&
                step !== "rollingBack" &&
                step !== "recovering"
        )
        .map((step) => phaseLabel(step))
        .join(" → ");
});
/** Whether the bundled source option is offered for this bound server. */
function bundledOptionAvailable(current: ServerUpdaterState["current"]): boolean {
    return current.binaryOrigin === "override" && current.targetKind === "managed";
}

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

/** Apply the persisted release source to the form choice. */
function applyPersistedSourceChoice(persistedSource: string) {
    if (persistedSource === PRESET_MEMOSPOT || persistedSource === PRESET_UPSTREAM) {
        sourcePreset = persistedSource;
    } else {
        sourcePreset = PRESET_CUSTOM;
        customSource = persistedSource;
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
        const bundledStillAvailable = bundledOptionAvailable(state.current);
        const droppedBundledChoice = sourcePreset === PRESET_BUNDLED && !bundledStillAvailable;
        const sourceBeforeSync = effectiveSource();
        // Never clobber typed-but-uncommitted form input: focus
        // and terminal-event refreshes preserve in-progress edits.
        if (syncForm) {
            const keepBundledChoice = sourcePreset === PRESET_BUNDLED && bundledStillAvailable;
            if (!keepBundledChoice) {
                applyPersistedSourceChoice(state.preferences.source);
            }
            globText = state.preferences.globOverride ?? "";
            customPattern = globText.trim().length > 0;
        } else if (droppedBundledChoice) {
            // Adopt finished under a dirty form: clamp the dangling
            // bundled choice to the persisted source and reload it.
            applyPersistedSourceChoice(state.preferences.source);
        }
        if (effectiveSource() !== sourceBeforeSync) {
            void loadReleases(true);
        }
    } catch (err) {
        actionError = String(err);
    }
}

function withoutCachedRelations(releases: ReleaseListEntry[]): ReleaseListEntry[] {
    return releases.map((release) => ({ ...release, relation: "unknown" as const }));
}

async function loadReleases(reset: boolean) {
    if (loadingReleases && !reset) return;
    const generation = ++loadGeneration;
    const source = effectiveSource();
    if (reset) {
        // A new source/load invalidates the previous selection
        // immediately, not only when the response lands.
        selectedTag = null;
        resolved = null;
        chosenAsset = null;
        const cached = releaseCache.get(source);
        if (cached !== undefined && cached.expiresAt > Date.now()) {
            // Cached backend relations were computed against an
            // older running version; never replay them as labels.
            releases = withoutCachedRelations(cached.releases);
            releasesPage = cached.page;
            releasesExhausted = cached.exhausted;
            sourceError = null;
            loadingReleases = false;
            return;
        }
        if (cached !== undefined) {
            releaseCache.delete(source);
            persistCache();
        }
    }
    loadingReleases = true;
    try {
        const page = reset ? 1 : releasesPage + 1;
        const result = await listServerUpdaterReleases(source, page);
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
        releaseCache.set(source, {
            releases: withoutCachedRelations(releases),
            page: releasesPage,
            exhausted: releasesExhausted,
            expiresAt: Date.now() + RELEASE_CACHE_TTL_MS
        });
        persistCache();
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
        if (sourcePreset === PRESET_CUSTOM) {
            // The backend canonicalizes GitHub URLs to owner/repo;
            // adopt it so cache keys and later syncs stay consistent.
            customSource = preferences.source;
        }
        globText = preferences.globOverride ?? "";
        customPattern = globText.trim().length > 0;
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
    if (sourcePreset === PRESET_BUNDLED) {
        invalidateSourceState();
        return;
    }
    invalidateSourceState();
    if (sourcePreset === PRESET_CUSTOM) {
        if (customSource.trim().length > 0) {
            await persistSource(customSource.trim());
        } else {
            releases = [];
            releasesExhausted = true;
            globText = "";
            customPattern = false;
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
        globText = "";
        customPattern = false;
        sourceError = null;
        return;
    }
    await persistSource(customSource.trim());
}

async function handleGlobChange() {
    try {
        actionError = null;
        await setServerUpdaterGlob(effectiveSource(), globEdited ? globText.trim() : null);
        formDirty = false;
    } catch (err) {
        actionError = String(err);
    }
    await resolveSelected();
}

async function handleCustomPatternChange(checked: boolean) {
    customPattern = checked;
    if (!checked) {
        const hadPattern = globEdited;
        globText = "";
        if (hadPattern && effectiveSource().length > 0) {
            await handleGlobChange();
        } else {
            formDirty = false;
        }
    } else {
        // An enabled pattern with no typed glob yet is uncommitted
        // form state; mark it dirty so a focus refresh cannot
        // re-derive the switch back off.
        formDirty = true;
    }
}

function handleShowPrereleasesChange(checked: boolean) {
    showPrereleases = checked;
    if (!checked) {
        const selected = releases.find((release) => release.tag === selectedTag);
        if (selected?.prerelease) {
            resolveGeneration += 1;
            resolving = false;
            selectedTag = null;
            resolved = null;
            chosenAsset = null;
        }
    }
}

const installDisabledReason = $derived.by((): string | null => {
    if (busy) return m.serverUpdaterBusy();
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

const adoptDisabledReason = $derived.by((): string | null => {
    const state = updaterState;
    if (state === null) return m.serverUpdaterAdoptUnknown();
    if (busy) return m.serverUpdaterBusy();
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
        if (!loadingReleases) {
            await loadReleases(true);
        }
    })();
    const onFocus = () => void refreshState(!formDirty);
    window.addEventListener("focus", onFocus);
    let unlisten: (() => void) | null = null;
    let unlistenShown: (() => void) | null = null;
    void listen("server-updater-shown", () => {
        void (async () => {
            await refreshState(!formDirty, true);
            // The window only hides while closed, so a reopen past
            // the cache TTL must revalidate instead of showing the
            // stale in-memory list; fresh entries stay untouched.
            const source = effectiveSource();
            if (!bundledSelected && !loadingReleases && source.length > 0) {
                const cached = releaseCache.get(source);
                if (cached === undefined || cached.expiresAt <= Date.now()) {
                    await loadReleases(true);
                }
            }
        })();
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

<div class="mx-auto flex h-dvh w-full max-w-5xl flex-col p-4">
  <div class="min-h-0 flex-1 overflow-y-auto ps-4 pe-4">
    <div>
      <h1 class="font-semibold uppercase tracking-[0.09rem] text-sm text-foreground mb-1">
        {m.serverUpdaterTitle()}
      </h1>
      <p class="text-sm text-muted-foreground">{m.serverUpdaterOverview()}</p>
    </div>

    {#if updaterState !== null}
      {#if updaterState.current.brokenOverride}
        <p class="mt-1 text-xs text-amber-700 dark:text-amber-300">
          {m.serverUpdaterBrokenOverride()}
        </p>
      {/if}
      {#if updaterState.current.binaryPathSet}
        <p class="mt-1 text-xs text-muted-foreground">{m.serverUpdaterBinaryPathSet()}</p>
      {/if}
      {#if updaterState.current.demoMode}
        <p class="mt-1 text-xs text-muted-foreground">{m.serverUpdaterDemoMode()}</p>
      {/if}
    {/if}

    {#if actionError !== null}
      <p
        class="mt-3 rounded-lg border border-destructive/50 bg-destructive/10 px-3 py-2 text-sm"
        role="alert"
      >
        {m.serverUpdaterError({ error: actionError })}
      </p>
    {/if}

    {#if updaterState?.recoveryRequired}
      <section
        class="mt-3 flex flex-wrap items-center gap-3 rounded-lg border border-destructive/50 bg-destructive/10 px-3 py-2.5"
        aria-labelledby="recovery-heading"
      >
        <div class="mr-auto text-sm">
          <h2 id="recovery-heading" class="font-semibold">{m.serverUpdaterRecoveryTitle()}</h2>
          <p>
            {
              updaterState.journal?.corrupt
              ? m.serverUpdaterRecoveryCorruptText()
              : m.serverUpdaterRecoveryText()
            }
          </p>
          {#if updaterState.journal !== null &&
    updaterState.journal !== undefined &&
    updaterState.journal.backupId !== ""}
            <p class="font-mono text-xs text-muted-foreground">
              {updaterState.journal.backupId} · {updaterState.journal.targetTag} · port {
                updaterState.journal.port
              }
            </p>
          {/if}
        </div>
        <Button disabled={busy} onclick={() => void handleRecover()}>
          {m.serverUpdaterRecoverButton()}
        </Button>
      </section>
    {/if}

    <div class="mt-3 flex justify-center">
      {#if updaterState !== null}
        <span
          class="inline-flex items-center gap-2 rounded-full border bg-card px-3 py-1 text-sm"
        >
          <span class="h-2 w-2 shrink-0 rounded-full bg-emerald-500 dark:bg-emerald-400"></span>
          {m.serverUpdaterVersion()}
          <strong class="font-mono font-semibold">
            {updaterState.current.version ?? m.serverUpdaterVersionUnknown()}
          </strong>
          <span class="text-muted-foreground">· {pillOrigin} · {pillBundledSegment}</span>
        </span>
      {:else}
        <span class="rounded-full border bg-card px-3 py-1 text-sm text-muted-foreground"
        >…</span>
      {/if}
    </div>

    <SettingToggle
      class="mt-3"
      name={m.serverUpdaterSelfManagedTitle()}
      desc={m.serverUpdaterSelfManagedShort()}
      tone="warning"
      bind:state={selfManagementOptedIn}
      disabled={updaterState === null}
    />

    {#if busy && activeSession !== null && activeSession.kind !== null}
      <section class="mt-3 rounded-lg border bg-card p-3" aria-labelledby="progress-heading">
        <h2 id="progress-heading" class="sr-only">{m.serverUpdaterProgress()}</h2>
        <div class="flex flex-wrap items-baseline gap-3 text-sm">
          <p class="font-medium" aria-live="polite">{phaseLabel(phase ?? "idle")}</p>
          {#if Number(activeSession.totalBytes) > 0}
            <p class="text-muted-foreground">
              {formatBytes(activeSession.receivedBytes)} / {
                formatBytes(activeSession.totalBytes)
              }
            </p>
          {/if}
          {#if busy && startedAt !== null}
            <p class="text-muted-foreground">
              {m.serverUpdaterElapsed()}: {formatElapsed(now - startedAt)}
            </p>
          {/if}
          {#if busy &&
    (activeSession?.kind === "install" || activeSession?.kind === "adopt") &&
    phase !== "rollingBack"}
            <Button
              class="ml-auto"
              variant="secondary"
              onclick={() => void cancelServerUpdaterInstall().catch((err) => (actionError = String(err)))}
            >
              {m.serverUpdaterCancel()}
            </Button>
          {/if}
        </div>
        <div
          class="mt-2.5 h-2 w-full overflow-hidden rounded bg-secondary"
          role="progressbar"
          aria-labelledby="progress-heading"
          aria-valuemin={0}
          aria-valuemax={100}
          aria-valuenow={percent === null ? undefined : Math.round(percent)}
          aria-busy={busy}
        >
          <div
            class="h-full bg-primary transition-[width] {percent === null ? 'animate-pulse' : ''}"
            style={`width: ${percent === null ? (busy ? 100 : 0) : percent}%`}
          >
          </div>
        </div>
        {#if remainingPhaseLabels !== ""}
          <p class="mt-1.5 text-xs text-muted-foreground">{remainingPhaseLabels}</p>
        {/if}
        {#if activeSession.awaitingConfirmation}
          <div class="mt-2 rounded-lg border border-amber-600/50 bg-amber-200/40 p-2.5 dark:border-amber-500/50 dark:bg-amber-500/10">
            <p class="text-sm">{m.serverUpdaterConfirmUnverifiedText()}</p>
            <Button
              class="mt-2"
              variant="warning"
              onclick={() => void confirmServerUpdaterUnverified().catch((err) => (actionError = String(err)))}
            >
              {m.serverUpdaterConfirmUnverifiedButton()}
            </Button>
          </div>
        {/if}
        {#if activeSession.error !== null}
          <p class="mt-2 text-sm text-destructive" role="alert">
            {m.serverUpdaterError({ error: activeSession.error })}
          </p>
        {/if}
        {#if activeSession.logLines.length > 0}
          <details class="mt-2">
            <summary class="cursor-pointer text-xs text-muted-foreground">
              {m.serverUpdaterProgress()}
            </summary>
            <ul class="mt-1 flex flex-col gap-0.5 font-mono text-xs text-muted-foreground">
              {#each activeSession.logLines as line, index (index)}
                <li>{line}</li>
              {/each}
            </ul>
          </details>
        {/if}
      </section>
    {:else if phase === "succeeded" && activeSession?.kind === "recover"}
      <section
        class="mt-3 flex flex-wrap items-baseline gap-x-3 rounded-lg border border-emerald-600/40 bg-emerald-500/10 px-3 py-2 text-sm dark:border-emerald-500/40"
        role="status"
      >
        <h2 class="font-semibold">{m.serverUpdaterRecoveredTitle()}</h2>
        <p class="text-muted-foreground">
          {m.serverUpdaterRecoveredText({ backupId: activeSession?.resultBackupId ?? "" })}
        </p>
      </section>
    {:else if phase === "succeeded"}
      <section
        class="mt-3 flex flex-wrap items-baseline gap-x-3 rounded-lg border border-emerald-600/40 bg-emerald-500/10 px-3 py-2 text-sm dark:border-emerald-500/40"
        role="status"
      >
        <h2 class="font-semibold">{m.serverUpdaterSucceededTitle()}</h2>
        <p class="text-muted-foreground">
          {
            m.serverUpdaterSucceededText({
                version: activeSession?.resultVersion ?? "",
                backupId: activeSession?.resultBackupId ?? ""
            })
          }
        </p>
      </section>
    {:else if phase === "cancelled"}
      <section
        class="mt-3 flex flex-wrap items-baseline gap-x-3 rounded-lg border bg-card px-3 py-2 text-sm"
        role="status"
      >
        <h2 class="font-semibold">{m.serverUpdaterCancelledTitle()}</h2>
        <p class="text-muted-foreground">{m.serverUpdaterCancelledText()}</p>
      </section>
    {:else if phase === "rolledBack"}
      <section
        class="mt-3 flex flex-wrap items-baseline gap-x-3 rounded-lg border border-amber-600/50 bg-amber-200/40 px-3 py-2 text-sm dark:border-amber-500/50 dark:bg-amber-500/10"
        role="status"
      >
        <h2 class="font-semibold">{m.serverUpdaterRolledBackTitle()}</h2>
        {#if activeSession?.error}
          <p class="text-muted-foreground">{activeSession.error}</p>
        {/if}
      </section>
    {:else if phase === "failed"}
      <section
        class="mt-3 flex flex-wrap items-baseline gap-x-3 rounded-lg border border-destructive/50 bg-destructive/10 px-3 py-2 text-sm"
        role="alert"
      >
        <h2 class="font-semibold">{m.serverUpdaterFailedTitle()}</h2>
        {#if activeSession?.error}
          <p>{m.serverUpdaterError({ error: activeSession.error })}</p>
        {/if}
      </section>
    {:else if phase === "critical"}
      <section
        class="mt-3 flex flex-wrap items-baseline gap-x-3 rounded-lg border border-destructive/50 bg-destructive/10 px-3 py-2 text-sm"
        role="alert"
      >
        <h2 class="font-semibold">{m.serverUpdaterCriticalTitle()}</h2>
        {#if activeSession?.error}
          <p>{m.serverUpdaterError({ error: activeSession.error })}</p>
        {/if}
      </section>
    {/if}

    <div class={`mt-4 grid gap-4 sm:grid-cols-[240px_minmax(0,1fr)] ${!selfManagementOptedIn ? "opacity-50" : ""}`}>
      <div>
        <span
          id="source-label"
          class="text-xs font-semibold uppercase tracking-[0.09rem] text-muted-foreground"
        >
          {m.serverUpdaterSource()}
        </span>
        <Select
          type="single"
          value={sourcePreset}
          items={sourceItems}
          onValueChange={(value) => {
              sourcePreset = value;
              void handlePresetChange();
          }}
          disabled={versionControlsDisabled}
        >
          <SelectTrigger class="mt-2 bg-card" aria-labelledby="source-label">
            <SelectValue placeholder={m.serverUpdaterSource()} />
          </SelectTrigger>
          <SelectContent {reduceAnimation}>
            {#each sourceItems as item (item.value)}
              <SelectItem value={item.value} label={item.label}>
                {item.label}
              </SelectItem>
            {/each}
          </SelectContent>
        </Select>
        {#if sourcePreset === PRESET_CUSTOM}
          <label class="mt-3 block text-sm" for="source-custom">
            {m.serverUpdaterCustomSource()}
          </label>
          <input
            id="source-custom"
            class="mt-1 w-full rounded-md border bg-background p-2 font-mono text-sm"
            disabled={versionControlsDisabled}
            bind:value={customSource}
            oninput={() => {
                formDirty = true;
            }}
            onchange={() => void handleCustomSourceChange()}
            placeholder="owner/repo"
          />
          <p class="mt-1 text-xs text-amber-700 dark:text-amber-300">
            {m.serverUpdaterCustomSourceNotice()}
          </p>
        {/if}
        {#if sourceError !== null}
          <p class="mt-2 text-sm text-destructive" role="alert">
            {m.serverUpdaterError({ error: sourceError })}
          </p>
        {/if}
      </div>

      <div>
        {#if !bundledSelected}
          <div class="flex items-center gap-3">
            <span class="flex items-center gap-2 text-sm">
              <span class="w-40 flex-none">{m.serverUpdaterShowPrereleases()}</span>
              <Switch
                checked={showPrereleases}
                disabled={versionControlsDisabled}
                aria-label={m.serverUpdaterShowPrereleases()}
                onCheckedChange={handleShowPrereleasesChange}
              />
            </span>
            {#if !releasesExhausted}
              <Button
                class="ml-auto"
                variant="secondary"
                disabled={loadingReleases}
                onclick={() => void loadReleases(false)}
              >
                {m.serverUpdaterLoadMore()}
              </Button>
            {/if}
          </div>

          <ChoiceList class="mt-2.5" scrollable label={m.serverUpdaterReleases()}>
            {#each displayedReleases as release, index (release.tag)}
              {@const relation = relationFor(updaterState?.current.version, release.tag) ?? release.relation}
              <li>
                <ChoiceRow
                  selected={selectedTag === release.tag}
                  isFirst={index === 0}
                  isLast={index === displayedReleases.length - 1}
                  disabled={versionControlsDisabled}
                  onclick={() => {
                      selectedTag = release.tag;
                      void resolveSelected();
                  }}
                >
                  <span class="font-mono font-medium">{release.tag}</span>
                  {#if release.prerelease}
                    <span
                      class="rounded bg-amber-500/15 px-1 text-xs font-medium text-amber-800 dark:text-amber-300"
                    >
                      {m.serverUpdaterPrerelease()}
                    </span>
                  {/if}
                  {#if relation === "current"}
                    <span class="rounded bg-primary/15 px-1 text-xs font-medium text-primary">
                      {m.serverUpdaterReleaseCurrent()}
                    </span>
                  {:else if relation === "newer"}
                    <span class="rounded bg-secondary px-1 text-xs font-medium">
                      {m.serverUpdaterReleaseNewer()}
                    </span>
                  {:else if relation === "older"}
                    <span
                      class="rounded bg-secondary px-1 text-xs font-medium text-muted-foreground"
                    >
                      {m.serverUpdaterReleaseOlder()}
                    </span>
                  {/if}
                  {#snippet trailing()}
                    {#if release.publishedAt}
                      <span class="text-muted-foreground">
                        {release.publishedAt.slice(0, 10)}
                      </span>
                    {/if}
                  {/snippet}
                </ChoiceRow>
              </li>
            {/each}
          </ChoiceList>
          {#if releases.length === 0 && !loadingReleases}
            <p class="mt-2 text-sm text-muted-foreground">{m.serverUpdaterNoReleases()}</p>
          {/if}

          <div class="mt-3 flex items-center gap-2">
            <span class="flex items-center gap-2 text-sm">
              <span class="w-40 flex-none">{m.serverUpdaterCustomAssetPattern()}</span>
              <Switch
                checked={customPattern}
                disabled={versionControlsDisabled}
                aria-label={m.serverUpdaterCustomAssetPattern()}
                onCheckedChange={(checked) => void handleCustomPatternChange(checked)}
              />
            </span>
            <input
              class="min-w-0 flex-1 rounded-md border bg-background p-2 font-mono text-sm disabled:opacity-40"
              disabled={!customPattern || versionControlsDisabled}
              bind:value={globText}
              oninput={() => {
                  formDirty = true;
              }}
              onchange={() => void handleGlobChange()}
              placeholder="memos-*-linux-*.tar.gz"
              aria-label={m.serverUpdaterGlob()}
            />
          </div>
          {#if !customPattern}
            <p class="mt-1 text-xs text-muted-foreground">{m.serverUpdaterGlobAutoHint()}</p>
          {/if}

          <div class="mt-3" aria-live="polite">
            {#if resolving}
              <p class="text-sm">…</p>
            {:else if selectedTag === null}
              <p class="text-sm text-muted-foreground">{m.serverUpdaterResolveHint()}</p>
            {:else if resolved !== null && resolved.matches.length === 0}
              <p class="text-sm text-destructive" role="alert">{m.serverUpdaterNoMatches()}</p>
              <ChoiceList class="mt-2" scrollable>
                {#each resolved.availableAssets as asset, index (asset.name)}
                  <li>
                    <ChoiceRow
                      isFirst={index === 0}
                      isLast={index === resolved.availableAssets.length - 1}
                    >
                      <span class="font-mono text-xs">{asset.name}</span>
                      {#snippet trailing()}
                        <span class="text-xs text-muted-foreground">
                          {formatBytes(asset.size)}
                        </span>
                      {/snippet}
                    </ChoiceRow>
                  </li>
                {/each}
              </ChoiceList>
            {:else if resolved !== null && resolved.matches.length > 0}
              {#if resolved.matches.length > 1}
                <p class="text-sm">{m.serverUpdaterPickAsset()}</p>
              {/if}
              <ChoiceList class="mt-2" scrollable>
                {#each resolved.matches as asset, index (asset.name)}
                  <li>
                    <ChoiceRow
                      selected={chosenAsset === asset.name}
                      isFirst={index === 0}
                      isLast={index === resolved.matches.length - 1}
                      disabled={versionControlsDisabled}
                      onclick={() => {
                          chosenAsset = asset.name;
                      }}
                    >
                      <span class="font-mono">{asset.name}</span>
                      {#snippet trailing()}
                        <span class="text-muted-foreground">{formatBytes(asset.size)}</span>
                      {/snippet}
                    </ChoiceRow>
                  </li>
                {/each}
              </ChoiceList>
            {/if}
          </div>
        {/if}
      </div>
    </div>

    <div class={`mt-4 flex flex-wrap items-center gap-3 border-t pt-3 ${!selfManagementOptedIn ? "opacity-50" : ""}`}>
      {#if bundledSelected}
        <p class="mr-auto text-sm text-muted-foreground">
          {#if adoptDisabledReason !== null}
            {adoptDisabledReason}
          {/if}
        </p>
        <Button
          variant="primary"
          disabled={adoptDisabledReason !== null || versionControlsDisabled}
          onclick={() => void handleAdopt()}
        >
          {m.serverUpdaterAdopt()}
        </Button>
      {:else}
        <p class="mr-auto text-sm text-muted-foreground">
          {#if installDisabledReason !== null}
            {installDisabledReason}
          {/if}
        </p>
        <Button
          variant="primary"
          disabled={installDisabledReason !== null || versionControlsDisabled}
          onclick={() => void handleInstall()}
        >
          {m.serverUpdaterInstall()}
        </Button>
      {/if}
    </div>
  </div>

  <section class="mt-3 shrink-0 border-t pt-3" aria-labelledby="backup-heading">
    <h2
      id="backup-heading"
      class="text-xs font-semibold uppercase tracking-[0.09rem] text-muted-foreground"
    >
      {m.serverUpdaterBackups()}
    </h2>
    {#if updaterState?.latestBackup}
      {@const backup = updaterState.latestBackup}
      <div class="mt-2 flex items-start gap-3">
        <div class="min-w-0 flex-1 text-sm text-muted-foreground">
          <p>
            <span class="font-mono break-all text-foreground">
              {
                m.serverUpdaterBackupFromTo({
                    from: backup.fromVersion ?? "—",
                    to: backup.toVersion ?? "—"
                })
              }
            </span>
            · {backup.createdAt.slice(0, 10)}
            <span class="rounded bg-primary/15 px-1 text-xs font-medium text-primary lowercase">
              {m.serverUpdaterLatest()}
            </span>
          </p>
          <p class="font-mono text-xs break-all">{backup.backupId}</p>
        </div>
        <div class="flex shrink-0 gap-2">
          <Button
            variant="secondary"
            disabled={rollbackDisabled}
            onclick={() => void handleRollback()}
          >
            {m.serverUpdaterRollbackShort()}
          </Button>
          <Button
            variant="secondary"
            onclick={() => openBackupManager().catch((err) => (actionError = String(err)))}
          >
            {m.serverUpdaterManageShort()}
          </Button>
        </div>
      </div>
      {#if !backup.restorable}
        <p class="mt-1 text-sm text-amber-700 dark:text-amber-300">
          {m.serverUpdaterUnrestorable()}
        </p>
      {/if}
    {:else}
      <div class="mt-2 flex flex-wrap items-center gap-3">
        <p class="mr-auto text-sm text-muted-foreground">{m.serverUpdaterNoBackup()}</p>
        <Button
          variant="secondary"
          onclick={() => openBackupManager().catch((err) => (actionError = String(err)))}
        >
          {m.serverUpdaterManageShort()}
        </Button>
      </div>
    {/if}
  </section>
</div>
