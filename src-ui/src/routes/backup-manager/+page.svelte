<script lang="ts">
import { listen } from "@tauri-apps/api/event";
import { ask } from "@tauri-apps/plugin-dialog";
import { onMount } from "svelte";
import { isActivePhase, mergeSessionState, PHASE_ORDER } from "#lib/backupManager";
import { Button } from "#lib/components/ui/button";
import { m } from "#lib/i18n";
import { formatBytes } from "#lib/serverUpdater";
import {
    cancelBackupOperation,
    createBackup,
    deleteBackup,
    getBackupManagerState,
    listBackups,
    restoreBackup,
    verifyBackup
} from "#lib/tauri";
import type { BackupEntry } from "#lib/types/gen/BackupEntry";
import type { BackupManagerSessionState } from "#lib/types/gen/BackupManagerSessionState";
import type { BackupManagerState } from "#lib/types/gen/BackupManagerState";
import type { ManagerOperationPhase } from "#lib/types/gen/ManagerOperationPhase";

let managerState = $state<BackupManagerState | null>(null);
let entries = $state<BackupEntry[]>([]);
let session = $state<BackupManagerSessionState | null>(null);
let actionError = $state<string | null>(null);

const activeSession = $derived(session ?? managerState?.activeOperation ?? null);
const phase = $derived(activeSession?.phase ?? null);
const busy = $derived(isActivePhase(phase));
const verification = $derived(
    phase === "succeeded" ? (activeSession?.verification ?? null) : null
);

const disabledReasonText = $derived.by((): string | null => {
    const reason = managerState?.disabledReason ?? null;
    if (reason === "remoteTarget") return m.backupManagerDisabledRemote();
    if (reason === "recoveryRequired") return m.backupManagerDisabledRecovery();
    if (reason === "notManagedTarget") return m.backupManagerDisabledNotManaged();
    return null;
});

const canMutate = $derived(!busy && disabledReasonText === null);

function phaseLabel(value: ManagerOperationPhase): string {
    switch (value) {
        case "stopping":
            return m.backupManagerPhaseStopping();
        case "creating":
            return m.backupManagerPhaseCreating();
        case "restoring":
            return m.backupManagerPhaseRestoring();
        case "starting":
            return m.backupManagerPhaseStarting();
        case "verifying":
            return m.backupManagerPhaseVerifying();
        case "deleting":
            return m.backupManagerPhaseDeleting();
        default:
            return "";
    }
}

function kindLabel(entry: BackupEntry): string {
    switch (entry.kind) {
        case "paired":
            return m.backupManagerKindPaired();
        case "preMigration":
            return m.backupManagerKindPreMigration();
        case "corrupt":
            return m.backupManagerKindCorrupt();
    }
}

function createdText(entry: BackupEntry): string {
    if (!entry.createdLabel) return "";
    return m.backupManagerCreated({
        createdAt: entry.createdLabel.slice(0, 19).replace("T", " ")
    });
}

function artifactsMissing(entry: BackupEntry): boolean {
    return (
        entry.kind === "paired" &&
        entry.restorable &&
        (!entry.binaryPresent || entry.databasePresent === false || entry.distPresent === false)
    );
}

function restoreDisabledReason(entry: BackupEntry): string | null {
    if (busy) return m.backupManagerBusy();
    if (disabledReasonText !== null) return disabledReasonText;
    if (!entry.restorable) return entry.unrestorableReason ?? null;
    if (entry.kind === "preMigration" && managerState?.demoMode) {
        return m.backupManagerDemoDbDisabled();
    }
    return null;
}

async function refreshState() {
    try {
        const [state, listed] = await Promise.all([getBackupManagerState(), listBackups()]);
        managerState = state;
        entries = listed;
        if (state.activeOperation !== null) {
            session = mergeSessionState(session, state.activeOperation);
        }
    } catch (err) {
        actionError = String(err);
    }
}

async function handleCreate() {
    try {
        actionError = null;
        await createBackup();
        await refreshState();
    } catch (err) {
        actionError = String(err);
    }
}

async function handleVerify(entry: BackupEntry) {
    try {
        actionError = null;
        await verifyBackup(entry.id);
        await refreshState();
    } catch (err) {
        actionError = String(err);
    }
}

async function handleRestore(entry: BackupEntry) {
    let message: string;
    let title: string;
    if (entry.kind === "preMigration") {
        title = m.backupManagerRestoreDbConfirmTitle();
        message = m.backupManagerRestoreDbConfirmMessage({
            currentDb: managerState?.currentDatabaseFile ?? "—",
            createdAt: entry.createdLabel.slice(0, 19).replace("T", " "),
            version: managerState?.currentVersion ?? "—"
        });
        const currentDb = managerState?.currentDatabaseFile ?? null;
        if (
            entry.databaseFileName !== null &&
            currentDb !== null &&
            entry.databaseFileName !== currentDb
        ) {
            message = `${message} ${m.backupManagerRestoreDbMismatch({
                backupDb: entry.databaseFileName,
                currentDb
            })}`;
        }
    } else {
        title = m.backupManagerRestorePairedConfirmTitle();
        message = m.backupManagerRestorePairedConfirmMessage({
            createdAt: entry.createdLabel.slice(0, 19).replace("T", " "),
            from: entry.fromVersion ?? "—",
            to: entry.toVersion ?? "—"
        });
        if (managerState?.demoMode) {
            message = `${message} ${m.backupManagerRestorePairedDemoMessage()}`;
        }
    }
    const ok = await ask(message, { title, kind: "warning" });
    if (!ok) return;
    try {
        actionError = null;
        await restoreBackup(entry.id);
        await refreshState();
    } catch (err) {
        actionError = String(err);
    }
}

async function handleDelete(entry: BackupEntry) {
    const detail = [
        entry.kind === "paired"
            ? m.backupManagerFromTo({
                  from: entry.fromVersion ?? "—",
                  to: entry.toVersion ?? "—"
              })
            : null,
        entry.createdLabel ? entry.createdLabel.slice(0, 19).replace("T", " ") : null,
        entry.totalSize !== null ? formatBytes(entry.totalSize) : null
    ]
        .filter((part): part is string => part !== null)
        .join(" · ");
    const ok = await ask(
        m.backupManagerDeleteConfirmMessage({
            kind: kindLabel(entry),
            id: entry.id,
            detail
        }),
        { title: m.backupManagerDeleteConfirmTitle(), kind: "warning" }
    );
    if (!ok) return;
    try {
        actionError = null;
        await deleteBackup(entry.id);
        await refreshState();
    } catch (err) {
        actionError = String(err);
    }
}

async function handleCancel() {
    try {
        await cancelBackupOperation();
    } catch (err) {
        actionError = String(err);
    }
}

onMount(() => {
    void refreshState();
    const onFocus = () => void refreshState();
    window.addEventListener("focus", onFocus);
    let unlisten: (() => void) | null = null;
    void listen<BackupManagerSessionState>("backup-manager-state", (event) => {
        session = mergeSessionState(session, event.payload);
        if (!isActivePhase(session?.phase ?? null)) {
            void refreshState();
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
    };
});

const succeededMessage = $derived.by((): string | null => {
    if (phase !== "succeeded" || activeSession === null) return null;
    switch (activeSession.kind) {
        case "create":
            return m.backupManagerSucceededCreate({
                backupId: activeSession.resultBackupId ?? ""
            });
        case "restorePaired":
            return m.backupManagerSucceededRestorePaired({
                version: activeSession.resultVersion ?? "",
                safetyId: activeSession.safetyBackupId ?? ""
            });
        case "restoreDatabase":
            return m.backupManagerSucceededRestoreDb({
                safetyId: activeSession.safetyBackupId ?? ""
            });
        case "delete":
            return m.backupManagerSucceededDelete({
                backupId: activeSession.resultBackupId ?? ""
            });
        default:
            return null;
    }
});
</script>

<div class="container mx-auto max-w-3xl p-4">
  <h1 class="mb-4 text-xl font-semibold">{m.backupManagerTitle()}</h1>

  {#if actionError !== null}
    <p
      class="mb-3 rounded border border-destructive/50 bg-destructive/10 p-2 text-sm"
      role="alert"
    >
      {m.backupManagerError({ error: actionError })}
    </p>
  {/if}

  {#if managerState?.recoveryRequired}
    <p class="mb-3 rounded border border-warning/60 bg-warning/10 p-2 text-sm">
      {m.backupManagerRecoveryPointer()}
    </p>
  {/if}

  <section class="mb-4 rounded-xl border bg-card p-3" aria-labelledby="create-heading">
    <h2 id="create-heading" class="font-medium">{m.backupManagerCreate()}</h2>
    <div class="mt-2 flex items-center gap-3">
      <Button disabled={!canMutate} onclick={() => void handleCreate()}>
        {m.backupManagerCreate()}
      </Button>
      {#if disabledReasonText !== null}
        <p class="text-sm text-muted-foreground">{disabledReasonText}</p>
      {/if}
    </div>
    {#if managerState?.demoMode}
      <p class="mt-2 text-sm text-muted-foreground">{m.backupManagerCreateDemoNote()}</p>
    {/if}
  </section>

  {#if busy && activeSession !== null && activeSession.kind !== null}
    <section class="mb-4 rounded-xl border bg-card p-3" aria-labelledby="progress-heading">
      <h2 id="progress-heading" class="font-medium">{m.backupManagerProgress()}</h2>
      <ol class="mt-2 flex flex-wrap gap-1" aria-label={m.backupManagerProgress()}>
        {#each PHASE_ORDER as stepPhase (stepPhase)}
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
      <p class="mt-2 text-sm">{phaseLabel(phase ?? "idle")}</p>
      {#if activeSession.kind === "create" ||
    activeSession.kind === "restorePaired" ||
    activeSession.kind === "restoreDatabase"}
        <Button
          class="mt-2"
          variant="secondary"
          onclick={() => void handleCancel()}
        >
          {m.backupManagerCancel()}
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

  {#if phase === "succeeded" && succeededMessage !== null}
    <section class="mb-4 rounded-xl border border-success/50 bg-success/10 p-3" role="status">
      <p class="text-sm">{succeededMessage}</p>
    </section>
  {:else if phase === "cancelled"}
    <section class="mb-4 rounded-xl border bg-card p-3" role="status">
      <h2 class="font-medium">{m.backupManagerCancelledTitle()}</h2>
    </section>
  {:else if phase === "rolledBack"}
    <section class="mb-4 rounded-xl border border-warning/60 bg-warning/10 p-3" role="status">
      <h2 class="font-medium">{m.backupManagerRolledBackTitle()}</h2>
      {#if activeSession?.error}
        <p class="mt-1 text-sm">{activeSession.error}</p>
      {/if}
    </section>
  {:else if phase === "failed"}
    <section
      class="mb-4 rounded-xl border border-destructive/50 bg-destructive/10 p-3"
      role="alert"
    >
      <h2 class="font-medium">{m.backupManagerFailedTitle()}</h2>
      {#if activeSession?.error}
        <p class="mt-1 text-sm">{m.backupManagerError({ error: activeSession.error })}</p>
      {/if}
    </section>
  {:else if phase === "critical"}
    <section
      class="mb-4 rounded-xl border border-destructive/50 bg-destructive/10 p-3"
      role="alert"
    >
      <h2 class="font-medium">{m.backupManagerCriticalTitle()}</h2>
      {#if activeSession?.error}
        <p class="mt-1 text-sm">{m.backupManagerError({ error: activeSession.error })}</p>
      {/if}
    </section>
  {/if}

  <section aria-labelledby="list-heading">
    <h2 id="list-heading" class="mb-2 font-medium">{m.backupManagerTitle()}</h2>
    {#if entries.length === 0}
      <p class="text-sm text-muted-foreground">{m.backupManagerEmpty()}</p>
    {/if}
    <ul class="flex flex-col gap-2">
      {#each entries as entry (entry.id)}
        {@const restoreReason = restoreDisabledReason(entry)}
        <li class="rounded-xl border bg-card p-3">
          <div class="flex flex-wrap items-center gap-2">
            <span class="rounded bg-secondary px-1.5 py-0.5 text-xs">
              {kindLabel(entry)}
            </span>
            <span class="font-mono text-sm font-medium">{entry.id}</span>
          </div>
          <p class="mt-1 text-sm">
            {#if entry.kind === "paired"}
              {
                m.backupManagerFromTo({
                    from: entry.fromVersion ?? "—",
                    to: entry.toVersion ?? "—"
                })
              }
              · {createdText(entry)}
              {#if entry.mode !== null}
                · {m.backupManagerMode({ mode: entry.mode })}
              {/if}
            {:else if entry.createdLabel}
              {createdText(entry)}
            {/if}
            {#if entry.totalSize !== null}
              · {m.backupManagerSize({ size: formatBytes(entry.totalSize) })}
            {/if}
          </p>
          {#if entry.kind === "preMigration" && entry.databaseFileName !== null}
            <p class="mt-1 font-mono text-xs text-muted-foreground">
              {entry.databaseFileName}
            </p>
          {/if}
          {#if artifactsMissing(entry)}
            <p class="mt-1 text-sm text-warning">{m.backupManagerArtifactsMissing()}</p>
          {/if}
          {#if !entry.restorable && entry.unrestorableReason !== null}
            <p class="mt-1 text-sm text-warning">{entry.unrestorableReason}</p>
          {/if}
          {#if entry.journalReferenced}
            <p class="mt-1 text-sm text-warning">{m.backupManagerJournalReferenced()}</p>
          {/if}
          {#if entry.kind === "preMigration" && managerState?.demoMode}
            <p class="mt-1 text-sm text-muted-foreground">
              {m.backupManagerDemoDbDisabled()}
            </p>
          {/if}
          {#if verification !== null && verification.backupId === entry.id}
            <p class="mt-1 text-sm {verification.ok ? 'text-success' : 'text-warning'}">
              {
                verification.ok
                ? m.backupManagerVerifyOk({ detail: verification.detail })
                : m.backupManagerVerifyFailed({ detail: verification.detail })
              }
            </p>
          {/if}
          <div class="mt-2 flex flex-wrap items-center gap-2">
            <Button
              variant="secondary"
              disabled={busy}
              onclick={() => void handleVerify(entry)}
            >
              {m.backupManagerVerify()}
            </Button>
            <Button
              variant="secondary"
              disabled={restoreReason !== null}
              onclick={() => void handleRestore(entry)}
            >
              {m.backupManagerRestore()}
            </Button>
            <Button
              variant="secondary"
              disabled={!canMutate || entry.journalReferenced}
              onclick={() => void handleDelete(entry)}
            >
              {m.backupManagerDelete()}
            </Button>
            {#if entry.kind !== "corrupt" && restoreReason !== null && !busy && entry.restorable}
              <p class="text-sm text-muted-foreground">{restoreReason}</p>
            {/if}
          </div>
        </li>
      {/each}
    </ul>
  </section>
</div>
