<!-- A collapsible JSON tree with copy-path and copy-value; strings go through Reveal. -->
<script lang="ts">
  import JsonView from './JsonView.svelte';
  import Reveal from './Reveal.svelte';

  interface Props {
    value: unknown;
    /** JSONPath of `value` (`$`, `$.params.arguments`, `$.items[2]`). */
    path?: string;
    label?: string | null;
    depth?: number;
  }

  let { value, path = '$', label = null, depth = 0 }: Props = $props();
  let toggled = $state<boolean | null>(null);
  const open = $derived(toggled ?? depth < 6);

  const kind = $derived(
    Array.isArray(value) ? 'array' : value === null ? 'null' : (typeof value as string),
  );
  const entries = $derived.by((): [string, unknown, string][] => {
    if (Array.isArray(value)) return value.map((v, i) => [String(i), v, `${path}[${i}]`]);
    if (kind === 'object') {
      return Object.entries(value as Record<string, unknown>).map(([key, child]) => [
        key,
        child,
        /^[A-Za-z_$][\w$]*$/.test(key) ? `${path}.${key}` : `${path}[${JSON.stringify(key)}]`,
      ]);
    }
    return [];
  });

  function copy(text: string): void {
    void navigator.clipboard?.writeText(text);
  }

  function scalar(v: unknown): string {
    return typeof v === 'string' ? JSON.stringify(v).slice(1, -1) : String(v);
  }
</script>

<div class="font-mono text-xs leading-5" style="padding-left: {depth ? 1 : 0}rem">
  <div class="group flex items-baseline gap-1">
    {#if kind === 'array' || kind === 'object'}
      <button
        type="button"
        class="text-muted-foreground"
        aria-expanded={open}
        onclick={() => (toggled = !open)}
      >
        {open ? '▾' : '▸'}
      </button>
    {/if}
    {#if label !== null}<span class="text-sky-700 dark:text-sky-300">
        <Reveal text={label} />
      </span>:{/if}
    {#if kind === 'array'}
      <span class="text-muted-foreground">[{entries.length}]</span>
    {:else if kind === 'object'}
      <span class="text-muted-foreground">{`{${entries.length}}`}</span>
    {:else if kind === 'string'}
      <span class="text-emerald-700 dark:text-emerald-300">"<Reveal text={scalar(value)} />"</span>
    {:else}
      <span class="text-violet-700 dark:text-violet-300">{scalar(value)}</span>
    {/if}
    <span class="invisible flex gap-1 group-hover:visible">
      <button
        type="button"
        class="text-muted-foreground hover:text-foreground"
        onclick={() => copy(path)}
      >
        copy path
      </button>
      <button
        type="button"
        class="text-muted-foreground hover:text-foreground"
        onclick={() => copy(JSON.stringify(value, null, 2) ?? String(value))}
      >
        copy value
      </button>
    </span>
  </div>
  {#if open}
    {#each entries as [key, child, childPath] (childPath)}
      <JsonView value={child} path={childPath} label={key} depth={depth + 1} />
    {/each}
  {/if}
</div>
