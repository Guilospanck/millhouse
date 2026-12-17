<script lang="ts">
  import type { Snippet } from 'svelte'

  let {
    title,
    label,
    sub,
    subTail,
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
    /** After `sub` and a slash; `sub` is what shrinks (ellipsis) first when the title is too wide. */
    subTail?: string
    focused?: boolean
    tone?: 'needs' | null
    right?: Snippet
    children: Snippet
    class?: string
  } = $props()
</script>

<section class="pane {extra}" class:on={focused} class:needs={tone === 'needs'} aria-label={label ?? title}>
  <h2 class:tail={!!subTail}>{#if subTail && sub}<span class="t">{title + ' · '}</span><span class="sh" title={sub}>{sub}</span><span class="t">{' / ' + subTail}</span>{:else}{title}{#if sub}{' · ' + sub}{/if}{/if}</h2>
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
  h2.tail {
    display: flex;
    max-width: calc(100% - 4.5em - 18px);
  }
  h2 .t {
    flex: none;
  }
  h2 .sh {
    flex: 0 1 auto;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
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
