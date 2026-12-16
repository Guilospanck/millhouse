<script lang="ts">
  import { onMount } from 'svelte'
  import Pane from './Pane.svelte'
  import Rich from './Rich.svelte'
  import { dialogFocus } from './dialog-focus'
  import { TOOLCHAINS_HINT, rowText, toggle, toolchainsKey } from './toolchains'
  import type { Out, ToolchainsBox } from './toolchains'

  let { box, onchange, onsave, onimage, onclose }: {
    box: ToolchainsBox
    /** The box after an edit of its own (cursor, checkboxes). */
    onchange: (b: ToolchainsBox) => void
    onsave: (ids: string[]) => void
    /** `b`: the project's image box. */
    onimage: () => void
    onclose: () => void
  } = $props()

  let root = $state<HTMLElement>()
  onMount(() => root?.focus())

  function act(out: Out) {
    if (out.kind === 'close') onclose()
    else if (out.kind === 'save') onsave(out.ids)
    else if (out.kind === 'image') onimage()
  }

  function keydown(e: KeyboardEvent) {
    if (e.ctrlKey || e.metaKey || e.altKey) return
    // A button keeps its own enter and space.
    if ((e.key === 'Enter' || e.key === ' ') && (e.target as HTMLElement).closest('button')) return
    if (!['Escape', 'Enter', 'ArrowDown', 'ArrowUp', 'j', 'k', ' ', 'b'].includes(e.key) && box.phase.kind === 'editing') return
    e.preventDefault()
    e.stopPropagation()
    const r = toolchainsKey(box, e.key)
    if (r.box !== box) onchange(r.box)
    act(r.out)
  }
</script>

<div class="scrim" role="presentation" onclick={onclose}></div>
<div class="dlg narrow">
  <Pane title={`toolchains of ${box.project}`} class="dlgp">
    {#snippet right()}esc{/snippet}
    <!-- svelte-ignore a11y_no_noninteractive_element_interactions, a11y_no_noninteractive_tabindex -->
    <div
      class="dlg-body"
      bind:this={root}
      role="dialog"
      aria-modal="true"
      aria-label={`Toolchains of ${box.project}`}
      tabindex="0"
      use:dialogFocus
      onkeydown={keydown}
    >
      <div class="rows" role="listbox" tabindex="-1" aria-label="Toolchains" aria-multiselectable="true">
        {#each box.rows as r, i (r.id)}
          <!-- svelte-ignore a11y_click_events_have_key_events -->
          <div
            class="row"
            class:at={i === box.cursor && box.phase.kind === 'editing'}
            role="option"
            tabindex="-1"
            aria-selected={r.selected}
            onclick={() => box.phase.kind === 'editing' && onchange(toggle(box, i))}
          >{rowText(r)}</div>
        {/each}
      </div>
      <p class="faint">image: {box.image ?? "the context's"}</p>
      {#if box.contextImage}
        <p class="faint">
          context image: {box.contextImage}{box.image ? ` (hidden by the project's: ${box.image})` : ''}
        </p>
      {/if}
      {#if box.note}<p class="note"><Rich text={box.note} /></p>{/if}
      {#if box.error}<p class="err" role="alert"><Rich text={box.error} /></p>{/if}
      {#if box.phase.kind === 'saved'}
        <p>saved:</p>
        {#each box.phase.lines as line, i (i)}<p class="line">- {line}</p>{/each}
        <div class="dfoot">
          <span>b new image · any other key closes</span>
          <span class="btns">
            <button type="button" class="btn" onclick={onimage}>new image <span class="k">b</span></button>
            <button type="button" class="btn" onclick={onclose}>close</button>
          </span>
        </div>
      {:else}
        <div class="dfoot">
          <span class="hintline">{box.phase.kind === 'saving' ? 'saving…' : TOOLCHAINS_HINT}</span>
          <span class="btns">
            <button type="button" class="btn" onclick={onclose}>cancel <span class="k">esc</span></button>
            <button
              type="button"
              class="btn go"
              disabled={box.phase.kind !== 'editing'}
              onclick={() => act({ kind: 'save', ids: box.rows.filter((r) => r.selected).map((r) => r.id) })}
            >save <span class="k">⏎</span></button>
          </span>
        </div>
      {/if}
    </div>
  </Pane>
</div>

<style>
  .note {
    color: var(--needs);
    margin: 0;
  }
  .row {
    padding: 2px 6px;
    white-space: pre-wrap;
    font-family: var(--mono, monospace);
    cursor: pointer;
    outline: none;
  }
  .row.at {
    background: var(--hover, rgb(128 128 128 / 0.18));
    color: var(--bright, inherit);
  }
  .line {
    padding-left: 16px;
  }
  .faint {
    color: var(--faint);
    margin: 0;
  }
</style>
