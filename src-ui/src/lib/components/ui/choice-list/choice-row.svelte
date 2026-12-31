<script lang="ts">
import type { Snippet } from "svelte";
import type { ClassValue } from "svelte/elements";
import Check from "svelte-radix/Check.svelte";

interface Props {
    selected?: boolean;
    isFirst?: boolean;
    isLast?: boolean;
    disabled?: boolean;
    onclick?: () => void;
    class?: ClassValue;
    children?: Snippet;
    trailing?: Snippet;
}

let {
    selected = false,
    isFirst = false,
    isLast = false,
    disabled = false,
    onclick = undefined,
    class: className = undefined,
    children,
    trailing
}: Props = $props();

const rowClass = $derived([
    "flex w-full flex-wrap items-center gap-2 px-3 pr-4 py-2 text-left text-sm",
    selected ? "bg-primary/10" : onclick !== undefined ? "hover:bg-background" : "",
    isFirst ? "rounded-t-[calc(var(--radius)-1px)]" : "",
    isLast ? "rounded-b-[calc(var(--radius)-1px)]" : "",
    onclick !== undefined ? "cursor-pointer disabled:cursor-not-allowed" : "",
    className
]);
</script>

{#snippet content()}
  <span class="flex w-4 shrink-0 items-center justify-center">
    {#if selected}
      <Check class="h-4 w-4" />
    {/if}
  </span>
  {@render children?.()}
  {#if trailing}
    <span class="ml-auto flex items-center gap-2">{@render trailing()}</span>
  {/if}
{/snippet}

{#if onclick !== undefined}
  <button type="button" class={rowClass} {disabled} aria-pressed={selected} {onclick}>
    {@render content()}
  </button>
{:else}
  <div class={rowClass}>{@render content()}</div>
{/if}
