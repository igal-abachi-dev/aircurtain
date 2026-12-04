<!-- Text with invisible characters shown as ⟦U+XXXX⟧ (never rendered as HTML). -->
<script lang="ts">
  import { revealInvisible } from '../reveal';

  let { text }: { text: string } = $props();
  const segments = $derived(revealInvisible(text));
</script>

{#each segments as segment, i (i)}{#if segment.invisible}<span
      class="reveal rounded bg-rose-200 px-0.5 text-rose-900 dark:bg-rose-900 dark:text-rose-100"
      title="invisible character"
    >
      {segment.text}
    </span>{:else}{segment.text}{/if}{/each}
