<!-- A JSON editor: CodeMirror with JSON lint, loaded on first use; a plain textarea in
     tests or when the editor can't load. -->
<script lang="ts">
  import { onMount } from 'svelte';

  interface Props {
    text: string;
    label: string;
    /** A plain textarea instead of CodeMirror. */
    plain?: boolean;
  }

  let { text = $bindable(), label, plain = false }: Props = $props();

  let host = $state<HTMLDivElement | null>(null);
  let failed = $state(false);

  onMount(() => {
    if (plain) return;
    let cancelled = false;
    let destroy: (() => void) | null = null;
    void (async () => {
      try {
        const [{ EditorView, basicSetup }, { json, jsonParseLinter }, { linter, lintGutter }] =
          await Promise.all([
            import('codemirror'),
            import('@codemirror/lang-json'),
            import('@codemirror/lint'),
          ]);
        if (cancelled || !host) return;
        const view = new EditorView({
          doc: text,
          parent: host,
          extensions: [
            basicSetup,
            json(),
            linter(jsonParseLinter()),
            lintGutter(),
            EditorView.updateListener.of((update) => {
              if (update.docChanged) text = update.state.doc.toString();
            }),
          ],
        });
        destroy = () => view.destroy();
      } catch {
        failed = true;
      }
    })();
    return () => {
      cancelled = true;
      destroy?.();
    };
  });
</script>

{#if plain || failed}
  <textarea
    bind:value={text}
    aria-label={label}
    spellcheck="false"
    rows="8"
    class="w-full rounded border border-input bg-transparent p-2 font-mono text-xs"></textarea>
{:else}
  <div
    bind:this={host}
    aria-label={label}
    class="max-h-72 overflow-auto rounded border border-input text-xs"
  ></div>
{/if}
