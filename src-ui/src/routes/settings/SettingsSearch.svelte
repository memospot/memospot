<script lang="ts">
import { onMount, tick } from "svelte";
import MagnifyingGlass from "svelte-radix/MagnifyingGlass.svelte";
import {
    createInitialSearchState,
    groupSettingsEntries,
    rankSettingsEntries,
    reduce,
    type SearchAction,
    type SettingSearchEntry,
    showNoResults
} from "#lib/settingsSearch";

type Props = {
    entries: SettingSearchEntry[];
    placeholder: string;
    clearLabel: string;
    noResultsLabel: string;
    onSelect: (entry: SettingSearchEntry) => void | Promise<void>;
};

type NavigatorWithUserAgentData = Navigator & {
    userAgentData?: {
        platform?: string;
    };
};

let { entries, placeholder, clearLabel, noResultsLabel, onSelect }: Props = $props();

let searchState = $state(createInitialSearchState());
let shortcutLabel = $state("CTRL F");
let searchFormElement: HTMLFormElement | undefined = $state(undefined);
let searchInputElement: HTMLInputElement | undefined = $state(undefined);
let searchDropdownElement: HTMLDivElement | undefined = $state(undefined);

const results = $derived(rankSettingsEntries(entries, searchState.query));
const groupedResults = $derived(groupSettingsEntries(results));
const visibleResults = $derived(groupedResults.flatMap((group) => group.items));
const noResults = $derived(showNoResults(searchState.query, groupedResults));

function dispatch(action: SearchAction) {
    const next = reduce(searchState, action);
    if (next !== searchState) searchState = next;
}

onMount(() => {
    const platform =
        (navigator as NavigatorWithUserAgentData).userAgentData?.platform ??
        navigator.platform ??
        "";
    shortcutLabel = /mac/i.test(platform) ? "CMD F" : "CTRL F";
});

function focusSearchInput() {
    searchInputElement?.focus();
    searchInputElement?.select();
    dispatch({ type: "focus" });
}

function createElementAttach<ElementType>(
    readCurrent: () => ElementType | undefined,
    writeCurrent: (value: ElementType | undefined) => void
) {
    return (node: ElementType) => {
        writeCurrent(node);
        return () => {
            if (readCurrent() === node) {
                writeCurrent(undefined);
            }
        };
    };
}

const setSearchInput = createElementAttach(
    () => searchInputElement,
    (value: HTMLInputElement | undefined) => {
        searchInputElement = value;
    }
);

const setSearchForm = createElementAttach(
    () => searchFormElement,
    (value: HTMLFormElement | undefined) => {
        searchFormElement = value;
    }
);

const setSearchDropdown = createElementAttach(
    () => searchDropdownElement,
    (value: HTMLDivElement | undefined) => {
        searchDropdownElement = value;
    }
);

function blurFocusedSearchElement() {
    const activeElement = document.activeElement;
    if (activeElement instanceof HTMLElement && searchFormElement?.contains(activeElement)) {
        activeElement.blur();
    }
}

function handleGlobalKeydown(event: KeyboardEvent) {
    const key = event.key.toLowerCase();
    const isCtrlOrMeta = event.ctrlKey || event.metaKey;
    const isSearchShortcut = key === "f3" || (isCtrlOrMeta && (key === "f" || key === "k"));

    if (!isSearchShortcut) {
        return;
    }

    event.preventDefault();
    focusSearchInput();
}

function handleDropdownKeydown(event: KeyboardEvent) {
    if (event.key === "Escape") {
        searchInputElement?.focus();
        dispatch({ type: "close" });
        return;
    }
    if (event.key !== "ArrowDown" && event.key !== "ArrowUp") {
        return;
    }
    if (visibleResults.length === 0) {
        return;
    }
    event.preventDefault();
    const focusedKey = (event.currentTarget as HTMLElement | null)?.dataset?.searchResultKey;
    const focusedIndex = visibleResults.findIndex(
        (candidate) => getResultKey(candidate) === focusedKey
    );
    if (focusedIndex >= 0) {
        dispatch({ type: "setActive", index: focusedIndex });
    }
    searchInputElement?.focus();
    dispatch({
        type: "move",
        delta: event.key === "ArrowDown" ? 1 : -1,
        count: visibleResults.length
    });
    void scrollHighlightedResultIntoView();
}

function handleSearchKeydown(event: KeyboardEvent) {
    if (!searchState.isOpen && event.key !== "Escape") {
        dispatch({ type: "focus" });
    }

    if (event.key === "Escape") {
        dispatch({ type: "close" });
        return;
    }

    if (visibleResults.length === 0) {
        return;
    }

    if (event.key === "ArrowDown") {
        event.preventDefault();
        dispatch({ type: "move", delta: 1, count: visibleResults.length });
        void scrollHighlightedResultIntoView();
    }

    if (event.key === "ArrowUp") {
        event.preventDefault();
        dispatch({ type: "move", delta: -1, count: visibleResults.length });
        void scrollHighlightedResultIntoView();
    }
}

function getResultKey(result: Pick<SettingSearchEntry, "sectionId" | "id">): string {
    return `${result.sectionId}::${result.id}`;
}

function isHighlightedResult(result: SettingSearchEntry): boolean {
    const activeResult = visibleResults[searchState.activeIndex];
    if (!activeResult) return false;
    return getResultKey(activeResult) === getResultKey(result);
}

function handleResultHover(result: SettingSearchEntry) {
    const hoveredResultKey = getResultKey(result);
    const nextIndex = visibleResults.findIndex(
        (candidate) => getResultKey(candidate) === hoveredResultKey
    );
    if (nextIndex >= 0) {
        dispatch({ type: "setActive", index: nextIndex });
    }
}

async function scrollHighlightedResultIntoView() {
    await tick();
    if (!searchState.isOpen || !searchDropdownElement) return;

    const resultButtons = searchDropdownElement.querySelectorAll<HTMLButtonElement>(
        "button[data-search-result='true']"
    );
    const activeElement = resultButtons[searchState.activeIndex];
    if (!activeElement) return;

    const viewTop = searchDropdownElement.scrollTop;
    const viewBottom = viewTop + searchDropdownElement.clientHeight;
    const itemTop = activeElement.offsetTop;
    const itemBottom = itemTop + activeElement.offsetHeight;

    if (itemTop < viewTop) {
        searchDropdownElement.scrollTop = itemTop;
        return;
    }

    if (itemBottom > viewBottom) {
        searchDropdownElement.scrollTop = itemBottom - searchDropdownElement.clientHeight;
    }
}

async function selectResult(entry: SettingSearchEntry) {
    dispatch({ type: "select" });
    try {
        await onSelect(entry);
    } finally {
        blurFocusedSearchElement();
    }
}

async function handleSearchSubmit(event: SubmitEvent) {
    event.preventDefault();
    if (visibleResults.length > 0) {
        await selectResult(visibleResults[searchState.activeIndex] ?? visibleResults[0]);
    }
}
</script>

<svelte:window onkeydown={handleGlobalKeydown} />

<form
  {@attach setSearchForm}
  class="relative mx-auto flex w-full max-w-xl items-center gap-2"
  onsubmit={handleSearchSubmit}
  onfocusout={(event) => {
      const nextTarget = event.relatedTarget as Node | null;
      if (!nextTarget || !event.currentTarget.contains(nextTarget)) {
          dispatch({ type: "close" });
      }
  }}
>
  <div class="relative w-full">
    <span
      class="pointer-events-none absolute left-3 top-1/2 z-10 -translate-y-1/2 text-muted-foreground"
    >
      <MagnifyingGlass class="size-4" />
    </span>
    <input
      type="search"
      value={searchState.query}
      oninput={(event) => {
          dispatch({ type: "query", value: event.currentTarget.value });
      }}
      {@attach setSearchInput}
      {placeholder}
      class="w-full appearance-none rounded-md border bg-input py-2 pl-10 pr-20 text-sm focus:outline-none md:min-w-72"
      aria-label={placeholder}
      onfocus={() => {
          dispatch({ type: "focus" });
          if (searchState.isOpen) {
              void scrollHighlightedResultIntoView();
          }
      }}
      onkeydown={handleSearchKeydown}
    />
    {#if searchState.query.trim().length > 0}
      <button
        type="button"
        class="bg-input absolute right-2 top-1/2 -translate-y-1/2 rounded-md border px-3 py-1 text-xs hover:bg-secondary"
        onclick={() => {
            dispatch({ type: "query", value: "" });
            dispatch({ type: "close" });
        }}
      >
        {clearLabel}
      </button>
    {:else}
      <span
        class="pointer-events-none absolute right-2 top-1/2 -translate-y-1/2 rounded-md border bg-input px-3 py-1 text-xs text-muted-foreground"
      >
        {shortcutLabel}
      </span>
    {/if}
  </div>

  {#if searchState.isOpen && searchState.query.trim().length > 0}
    <div
      {@attach setSearchDropdown}
      class="absolute left-0 top-full z-30 mt-2 max-h-[60vh] w-full overflow-y-auto rounded-lg border bg-popover p-2 shadow-lg md:min-w-md"
    >
      {#if groupedResults.length > 0}
        {#each groupedResults as group (group.sectionId)}
          <div class="mb-2 border-t border-border/60 pt-1 first:border-t-0 first:pt-0 last:mb-0">
            <p class="mb-1 mt-1 px-2 text-xs font-semibold uppercase tracking-wide text-muted-foreground first:mt-0">
              {group.sectionLabel}
            </p>
            <div class="space-y-1">
              {#each group.items as result (getResultKey(result))}
                <button
                  type="button"
                  data-search-result="true"
                  data-search-result-key={getResultKey(result)}
                  class={{
                      "block w-full rounded-md px-2 py-1.5 text-left text-sm": true,
                      "bg-accent text-accent-foreground": isHighlightedResult(result),
                      "hover:bg-secondary/70": !isHighlightedResult(result)
                  }}
                  onclick={async () => {
                      await selectResult(result);
                  }}
                  onkeydown={handleDropdownKeydown}
                  onmouseenter={() => {
                      handleResultHover(result);
                  }}
                >
                  <div class="font-medium">{result.label}</div>
                  {#if result.keywords.length > 0}
                    <div class="text-xs text-muted-foreground">
                      {result.keywords.slice(0, 2).join(" · ")}
                    </div>
                  {/if}
                </button>
              {/each}
            </div>
          </div>
        {/each}
      {:else if noResults}
        <p class="px-2 py-2 text-sm text-muted-foreground">
          {noResultsLabel}
        </p>
      {/if}
    </div>
  {/if}
</form>
