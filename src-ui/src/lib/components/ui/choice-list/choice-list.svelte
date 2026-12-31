<script lang="ts">
import type { Snippet } from "svelte";
import type { ClassValue } from "svelte/elements";

interface Props {
    scrollable?: boolean;
    label?: string;
    class?: ClassValue;
    children?: Snippet;
}

let {
    scrollable = false,
    label = undefined,
    class: className = undefined,
    children
}: Props = $props();
</script>

<ul
  class={[
      "divide-y rounded-lg border bg-card text-sm",
      scrollable && "max-h-[11.5rem] overflow-y-auto",
      className
  ]}
  aria-label={label}
>
  {@render children?.()}
</ul>
