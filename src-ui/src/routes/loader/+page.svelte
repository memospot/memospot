<script lang="ts">
import { isTauri } from "@tauri-apps/api/core";
import { mode } from "mode-watcher";
import { onMount } from "svelte";
import { Button } from "#lib/components/ui/button";
import { m } from "#lib/i18n";
import { readReduceAnimation } from "#lib/reduceAnimation";
import { getEnv, getServerState, openSettings, pingMemos, restartApp } from "#lib/tauri";
import type { RemoteUrlErrorKind } from "#lib/types/gen/RemoteUrlErrorKind";
import { classifyServerTarget } from "./loaderState";

const CONFIG = {
    MAX_RETRIES: 10,
    RETRY_DELAY_MS: 300,
    EXPONENTIAL_BACKOFF: true,
    DEBUG_NO_REDIRECT: isTauri() === false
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

let redirectDetails = $state({
    isError: false,
    isConnected: false,
    isLocalhost: false,
    isInvalidUrl: false,
    displayUrl: "",
    invalidReason: "invalid" as RemoteUrlErrorKind,
    retries: 0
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

async function redirectWhenReady() {
    const debugNoRedirect =
        CONFIG.DEBUG_NO_REDIRECT ||
        ["true", "on", "1"].includes((await getEnv("MEMOSPOT_NO_REDIRECT")).toLowerCase());
    const debugDelayRedirectSecs = Number.parseInt(
        (await getEnv("MEMOSPOT_DELAY_REDIRECT_SECS")) ?? "0",
        10
    );

    const target = await getServerState()
        .then(classifyServerTarget)
        .catch((error) => {
            console.error("Failed to read server state:", error);
            return null;
        });
    if (!target) {
        redirectDetails.isError = true;
        return redirectDetails;
    }
    if (target.kind === "invalid") {
        redirectDetails.isError = true;
        redirectDetails.isInvalidUrl = true;
        redirectDetails.displayUrl = target.display;
        redirectDetails.invalidReason = target.reason;
        return redirectDetails;
    }

    const memosUrl = target.url.endsWith("/") ? target.url.slice(0, -1) : target.url;
    redirectDetails.isLocalhost = target.isLocalhost;
    redirectDetails.displayUrl =
        memosUrl.replace("http://", "").replace("https://", "") || "_URL_";

    for (
        redirectDetails.retries = 0;
        redirectDetails.retries < CONFIG.MAX_RETRIES;
        redirectDetails.retries++
    ) {
        if (!debugNoRedirect && (await pingMemos(memosUrl).catch(() => false))) {
            redirectDetails.isConnected = true;
            if (debugDelayRedirectSecs) {
                await new Promise((resolve) => {
                    setTimeout(resolve, debugDelayRedirectSecs * 1000);
                });
            }

            globalThis.location.replace(memosUrl);
            return redirectDetails;
        }
        await new Promise((resolve) => {
            setTimeout(
                resolve,
                CONFIG.RETRY_DELAY_MS *
                    (CONFIG.EXPONENTIAL_BACKOFF ? redirectDetails.retries + 1 : 1)
            );
        });
    }

    redirectDetails.isError = true;

    return redirectDetails;
}

onMount(async () => {
    try {
        redirectDetails = await redirectWhenReady();
    } catch (error) {
        console.error("Failed to prepare the loader:", error);
        redirectDetails.isError = true;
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
        aria-valuemax={CONFIG.MAX_RETRIES}
        aria-valuenow={redirectDetails.isConnected
        ? CONFIG.MAX_RETRIES
        : Math.min(redirectDetails.retries, CONFIG.MAX_RETRIES)}
      >
        <svg width="184" height="184" viewBox="0 0 184 184" aria-hidden="true">
          {#each Array(CONFIG.MAX_RETRIES) as _, tick}
            <line
              class={{
                  tick: true,
                  "stroke-[#d5d5da] dark:stroke-[#63636b]":
                      tick >=
                      (redirectDetails.isConnected ? CONFIG.MAX_RETRIES : redirectDetails.retries),
                  "stroke-[#2f251c] dark:stroke-[#eae5d8]":
                      tick < (redirectDetails.isConnected ? CONFIG.MAX_RETRIES : redirectDetails.retries)
              }}
              x1="92"
              y1="16"
              x2="92"
              y2="4"
              stroke-width="2"
              stroke-linecap="round"
              transform="rotate({tick * (360 / CONFIG.MAX_RETRIES)} 92 92)"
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
        {
          redirectDetails.isInvalidUrl ? m.loaderInvalidServerUrl() : m.loaderSomethingWentWrong()
        }
      </h1>
      <p class="mt-2 text-sm leading-relaxed text-muted-foreground">
        {#if redirectDetails.isInvalidUrl}
          {invalidReasonText(redirectDetails.invalidReason)}
          {m.loaderInvalidServerUrlHint()}
        {:else}
          {m.loaderNoResponse()}
          {#if redirectDetails.isLocalhost}
            {m.loaderTryRestartingMemospot()}
          {:else}
            {@html m.loaderErrRemoteServerNotReachable()}
          {/if}
        {/if}
      </p>
      <div class="mt-5 flex flex-wrap justify-center gap-2">
        {#if !redirectDetails.isInvalidUrl}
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
