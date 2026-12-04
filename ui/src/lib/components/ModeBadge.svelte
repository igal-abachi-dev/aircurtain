<script lang="ts">
  let { mode }: { mode: string } = $props();

  const CLASSES: Record<string, string> = {
    dev: 'bg-amber-100 text-amber-900 ring-amber-400 dark:bg-amber-900/60 dark:text-amber-100',
    policy: 'bg-sky-100 text-sky-900 ring-sky-400 dark:bg-sky-900/60 dark:text-sky-100',
    locked: 'bg-rose-100 text-rose-900 ring-rose-400 dark:bg-rose-900/60 dark:text-rose-100',
    monitor: 'bg-slate-100 text-slate-800 ring-slate-400 dark:bg-slate-800 dark:text-slate-100',
  };
</script>

<span
  class="mode-badge inline-block rounded px-1.5 text-[11px] font-semibold uppercase ring-1 {CLASSES[
    mode
  ] ?? CLASSES.monitor}"
  data-mode={mode}
>
  {mode}
</span>
