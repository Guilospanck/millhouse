<script lang="ts">
  import type { Snippet } from 'svelte'

  let {
    title,
    label,
    sub,
    focused = false,
    tone = null,
    right,
    children,
    class: extra = '',
  }: {
    title: string
    /** Accessible name when the shown title is only a glyph. */
    label?: string
    sub?: string
    focused?: boolean
    tone?: 'needs' | null
    right?: Snippet
    children: Snippet
    class?: string
  } = $props()
</script>

<section class="pane {extra}" class:on={focused} class:needs={tone === 'needs'} aria-label={label ?? title}>
  <h2>{title}{#if sub}{' · ' + sub}{/if}</h2>
  {#if right}<span class="fk">{@render right()}</span>{/if}
  {@render children()}
</section>

<style>
  .pane {
    position: relative;
    border: 1px solid var(--frame);
    border-radius: 6px;
    min-width: 0;
    min-height: 0;
  }
  .pane.on {
    border-color: var(--focus);
  }
  .pane.needs {
    border-color: var(--needs);
  }
  h2 {
    position: absolute;
    top: -8px;
    left: 9px;
    margin: 0;
    padding: 0 5px;
    background: var(--bg);
    font: inherit;
    line-height: 14px;
    color: var(--text);
    font-weight: 700;
    white-space: nowrap;
    z-index: 2;
  }
  .pane.on > h2 {
    color: var(--bright);
  }
  .pane.needs > h2 {
    color: var(--needs);
  }
  .fk:empty {
    display: none;
  }
  .fk {
    position: absolute;
    top: -8px;
    right: 9px;
    padding: 0 5px;
    background: var(--bg);
    line-height: 14px;
    color: var(--faint);
    z-index: 2;
    white-space: nowrap;
  }
</style>
