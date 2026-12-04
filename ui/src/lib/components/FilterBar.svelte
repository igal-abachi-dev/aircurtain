<!-- `method:tools/call tool:query status:denied "free text"` → API query parameters. -->
<script lang="ts">
  import type { FrameSearch } from '../api/client';
  import { parseFilter } from '../filter';

  interface Props {
    onchange: (params: FrameSearch) => void;
    /** Debounce in ms. */
    delay?: number;
  }

  let { onchange, delay = 200 }: Props = $props();
  let text = $state('');
  const parsed = $derived(parseFilter(text));

  $effect(() => {
    const params = parsed.params;
    const timer = setTimeout(() => onchange(params), delay);
    return () => clearTimeout(timer);
  });
</script>

<div class="flex flex-wrap items-center gap-2 border-b border-slate-200 px-3 py-2 dark:border-slate-800">
  <input
    type="search"
    bind:value={text}
    placeholder={'method:tools/call tool:query status:denied "free text"'}
    aria-label="Filter frames"
    spellcheck="false"
    class="min-w-64 flex-1 rounded border border-slate-300 bg-transparent px-2 py-1 font-mono text-sm dark:border-slate-700"
  />
  {#each parsed.chips as chip, i (i)}
    <span class="chip rounded-full bg-muted px-2 py-0.5 text-xs" data-key={chip.key}
      >{chip.key === 'text' ? `“${chip.value}”` : `${chip.key}: ${chip.value}`}</span
    >
  {/each}
</div>
