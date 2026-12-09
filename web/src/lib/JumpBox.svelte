<script lang="ts">
  import Pane from './Pane.svelte'
  import { dialogFocus } from './dialog-focus'
  import { jumpSel, results, sectionName } from './jump'
  import type { JumpCtx, JumpItem } from './jump'

  let {
    ctx,
    onrun,
    onclose,
  }: { ctx: JumpCtx; onrun: (item: JumpItem) => void; onclose: () => void } = $props()

  let query = $state('')
  let sel = $state(0)
  let panel = $state<HTMLElement>()

  const list = $derived(results(query, ctx))
  /** The rows with a header before the first row of each section. */
  const rows = $derived(
    list.map((r, i) => {
      const head = sectionName(r.section)
      return { ...r, head: i === 0 || sectionName(list[i - 1].section) !== head ? head : null }
    }),
  )

  // A new query starts at the top.
  $effect(() => {
    void query
    sel = 0
  })
  $effect(() => {
    void sel
    panel?.querySelector('[role="option"][aria-selected="true"]')?.scrollIntoView?.({ block: 'nearest' })
  })

  function onkeydown(e: KeyboardEvent) {
    if (e.key === 'Escape') {
      e.preventDefault()
      e.stopPropagation()
      onclose()
    } else if (e.key === 'Enter') {
      e.preventDefault()
      e.stopPropagation()
      const r = list[sel]
      if (r) onrun(r.item)
    } else if (['ArrowDown', 'ArrowUp', 'PageDown', 'PageUp', 'Home', 'End', 'Tab'].includes(e.key)) {
      e.preventDefault()
      e.stopPropagation()
      sel = jumpSel(sel, list.length, e.key, e.shiftKey)
    }
  }
</script>

<div class="scrim" role="presentation" onclick={onclose}></div>
<div class="dlg" style="width: min(608px, 94vw)">
  <Pane title="jump" class="dlgp">
    {#snippet right()}esc{/snippet}
    <div class="dlg-body" bind:this={panel} role="dialog" aria-modal="true" aria-label="Jump box" use:dialogFocus>
      <input
        class="fld"
        bind:value={query}
        {onkeydown}
        aria-label="Jump to"
        role="combobox"
        aria-expanded="true"
        aria-controls="jump-results"
        aria-autocomplete="list"
        aria-activedescendant={list.length > 0 ? `jump-opt-${sel}` : undefined}
        placeholder="a ticket, a project or a command"
        autocomplete="off"
      />
      <div role="listbox" id="jump-results" aria-label="Results">
        {#each rows as r, i}
          {#if r.head}<h3>{r.head}</h3>{/if}
          <!-- svelte-ignore a11y_click_events_have_key_events -->
          <div role="option" id={`jump-opt-${i}`} aria-selected={i === sel} class:on={i === sel} tabindex="-1" onclick={() => onrun(r.item)}>
            {r.line}
          </div>
        {/each}
      </div>
      <p class="hintline">
        <kbd>↑</kbd> <kbd>↓</kbd> move · <kbd>enter</kbd> run · <kbd>esc</kbd> close
      </p>
    </div>
  </Pane>
</div>

<style>
  [role='listbox'] {
    display: flex;
    flex-direction: column;
  }
  h3 {
    margin: 6px 0 2px 10px;
    font: inherit;
    font-weight: 700;
    color: var(--faint);
  }
  [role='option'] {
    padding: 2px 10px;
    white-space: pre;
    color: var(--text);
    cursor: pointer;
  }
  [role='option'].on {
    background: var(--sel);
    color: var(--bright);
    box-shadow: inset 2px 0 0 var(--you);
  }
</style>
