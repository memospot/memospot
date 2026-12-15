<script lang="ts">
import { mode } from "mode-watcher";
import { onDestroy, onMount } from "svelte";
import { Button } from "#lib/components/ui/button";
import { m } from "#lib/i18n";
import { readReduceAnimation } from "#lib/reduceAnimation";
import {
    getEnv,
    getServerState,
    getSpawnFailure,
    openSettings,
    pingMemos,
    restartApp
} from "#lib/tauri";
import type { RemoteUrlErrorKind } from "#lib/types/gen/RemoteUrlErrorKind";
import {
    INITIAL_LOADER_STATE,
    LOADER_MAX_RETRIES,
    type LoaderPorts,
    type LoaderState,
    runLoaderFlow,
    watchSpawnFailure,
    withSpawnFailure
} from "./loaderFlow";

const loaderPorts: LoaderPorts = {
    getEnv,
    getServerState,
    getSpawnFailure,
    pingMemos,
    sleep: (delayMs) => new Promise((resolve) => setTimeout(resolve, delayMs)),
    redirect: (url) => globalThis.location.replace(url),
    logError: (message, error) => console.error(message, error)
};

const logo = {
    light: "memos_paper.svg",
    dark: "memos_dark.svg"
};

let logoImg = $state(logo[mode.current ?? "light"]);
$effect(() => {
    const current = mode.current ?? "light";
    const next = logo[current];
    if (logoImg !== next) {
        logoImg = next;
    }
});

const reduceAnimation = readReduceAnimation();

let redirectDetails = $state<LoaderState>({ ...INITIAL_LOADER_STATE });
let destroyed = false;

onDestroy(() => {
    destroyed = true;
});

function invalidReasonText(reason: RemoteUrlErrorKind): string {
    switch (reason) {
        case "missingScheme":
            return m.loaderInvalidServerUrlMissingScheme();
        case "unsupportedScheme":
            return m.loaderInvalidServerUrlUnsupportedScheme();
        case "missingHost":
            return m.loaderInvalidServerUrlMissingHost();
        case "credentialsNotAllowed":
            return m.loaderInvalidServerUrlCredentials();
        case "queryOrFragmentNotAllowed":
            return m.loaderInvalidServerUrlQueryOrFragment();
        default:
            return m.loaderInvalidServerUrlGeneric();
    }
}

onMount(async () => {
    try {
        redirectDetails = await runLoaderFlow(loaderPorts, {
            onStateChange: (state) => {
                redirectDetails = state;
            }
        });
    } catch (error) {
        console.error("Failed to prepare the loader:", error);
        redirectDetails = { ...redirectDetails, isError: true };
    }
    if (
        !destroyed &&
        redirectDetails.isError &&
        redirectDetails.isLocalhost &&
        !redirectDetails.isInvalidUrl &&
        !redirectDetails.isInvalidBinary &&
        !redirectDetails.isSpawnFailed &&
        !redirectDetails.isConnected
    ) {
        void watchSpawnFailure(
            loaderPorts,
            (failure) => {
                redirectDetails = withSpawnFailure(redirectDetails, failure);
            },
            { shouldContinue: () => !destroyed }
        );
    }
});
</script>

<main
  class={{
      "absolute h-full w-full flex items-center justify-center px-6 py-16": true,
      "motion-preset-fade": !reduceAnimation,
      "reduce-motion": reduceAnimation
  }}
>
  {#if !redirectDetails.isError}
    <h1 id="status" class="sr-only" aria-live="polite">
      {redirectDetails.isConnected ? m.loaderConnected() : m.loaderWaitingForServer()}
    </h1>
    <div class="flex flex-col items-center">
      <div
        class="stage"
        title="Memos logo"
        role="progressbar"
        aria-labelledby="status"
        aria-valuemin={0}
        aria-valuemax={LOADER_MAX_RETRIES}
        aria-valuenow={redirectDetails.isConnected
        ? LOADER_MAX_RETRIES
        : Math.min(redirectDetails.retries, LOADER_MAX_RETRIES)}
      >
        <svg width="184" height="184" viewBox="0 0 184 184" aria-hidden="true">
          {#each Array(LOADER_MAX_RETRIES) as _, tick}
            <line
              class={{
                  tick: true,
                  "stroke-[#d5d5da] dark:stroke-[#63636b]":
                      tick >=
                      (redirectDetails.isConnected ? LOADER_MAX_RETRIES : redirectDetails.retries),
                  "stroke-[#2f251c] dark:stroke-[#eae5d8]":
                      tick < (redirectDetails.isConnected ? LOADER_MAX_RETRIES : redirectDetails.retries)
              }}
              x1="92"
              y1="16"
              x2="92"
              y2="4"
              stroke-width="2"
              stroke-linecap="round"
              transform="rotate({tick * (360 / LOADER_MAX_RETRIES)} 92 92)"
            />
          {/each}
        </svg>
        <img src={logoImg} alt="Memos" />
      </div>
      <p class="mt-4 text-center text-sm text-muted-foreground" aria-hidden="true">
        {redirectDetails.isConnected ? m.loaderConnected() : m.loaderWaitingForServer()}
      </p>
    </div>
  {:else}
    <div class="w-full max-w-md rounded-2xl border bg-card px-8 py-9 text-center shadow-xl">
      <h1 id="status" class="text-xl font-semibold tracking-tight" aria-live="polite">
        {#if redirectDetails.isInvalidUrl}
          {m.loaderInvalidServerUrl()}
        {:else if redirectDetails.isInvalidBinary}
          {m.loaderInvalidMemosBinary()}
        {:else if redirectDetails.isSpawnFailed}
          {m.loaderSpawnFailed()}
        {:else}
          {m.loaderSomethingWentWrong()}
        {/if}
      </h1>
      <p class="mt-2 text-sm leading-relaxed text-muted-foreground">
        {#if redirectDetails.isInvalidUrl}
          {invalidReasonText(redirectDetails.invalidReason)}
          {m.loaderInvalidServerUrlHint()}
        {:else if redirectDetails.isInvalidBinary}
          {m.loaderInvalidMemosBinaryHint()}
        {:else if redirectDetails.isSpawnFailed}
          {m.loaderSpawnFailedHint()}
        {:else}
          {m.loaderNoResponse()}
          {#if redirectDetails.isLocalhost}
            {m.loaderTryRestartingMemospot()}
          {:else}
            {@html m.loaderErrRemoteServerNotReachable()}
          {/if}
        {/if}
      </p>
      {#if redirectDetails.isSpawnFailed && redirectDetails.spawnError}
        <pre class="mt-3 max-h-40 overflow-auto whitespace-pre-wrap break-words rounded-md bg-muted px-3 py-2 text-left font-mono text-xs text-muted-foreground">{redirectDetails.spawnError}</pre>
      {/if}
      <div class="mt-5 flex flex-wrap justify-center gap-2">
        {#if !redirectDetails.isInvalidUrl &&
    !redirectDetails.isInvalidBinary &&
    !redirectDetails.isSpawnFailed}
          <Button
            title={m.loaderCheckAgainIfServerStarted()}
            onclick={() => window.location.replace(window.location.href)}
          >
            {m.loaderCheckAgain()}
          </Button>
        {/if}
        <Button
          onclick={() => {
              openSettings().catch((error) => console.warn("Failed to open settings:", error));
          }}
        >
          {m.loaderSettings()}
        </Button>
        <Button
          onclick={() => {
              restartApp().catch((error) => console.warn("Failed to restart:", error));
          }}
        >
          {m.loaderRestart()}
        </Button>
      </div>
      <p class="mt-5 font-mono text-xs tabular-nums text-muted-foreground">
        {redirectDetails.displayUrl}
      </p>
    </div>
  {/if}
</main>

<style>
img {
    image-rendering: high-quality;
}
.stage {
    position: relative;
    width: 184px;
    height: 184px;
    margin: 0 auto;
}
.stage img {
    position: absolute;
    inset: 32px;
    width: 120px;
    height: 120px;
    object-fit: contain;
}
.tick {
    transition: stroke 0.3s ease;
}
@media (prefers-reduced-motion: reduce) {
    .tick {
        transition: none;
    }
}
.reduce-motion .tick {
    transition: none;
}
</style>
