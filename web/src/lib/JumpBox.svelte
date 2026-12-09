<script lang="ts">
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

<div class="backdrop" role="presentation" onclick={onclose}></div>
<div class="panel" bind:this={panel} role="dialog" aria-modal="true" aria-label="Jump box" use:dialogFocus>
  <input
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
  <p class="hint">
    <kbd>↑</kbd> <kbd>↓</kbd> move · <kbd>enter</kbd> run · <kbd>esc</kbd> close
  </p>
</div>

<style>
  .backdrop {
    position: fixed;
    inset: 0;
    background: rgba(0, 0, 0, 0.4);
    z-index: 20;
  }
  .panel {
    position: fixed;
    z-index: 21;
    top: 10vh;
    left: 50%;
    transform: translateX(-50%);
    width: min(38rem, 94vw);
    max-height: 80vh;
    overflow-y: auto;
    box-sizing: border-box;
    display: flex;
    flex-direction: column;
    gap: 0.3rem;
    padding: 1rem;
    background: var(--card);
    border: 1px solid var(--border);
    border-radius: 8px;
  }
  input {
    font: inherit;
    font-size: 1rem;
    color: var(--text);
    background: var(--bg);
    border: 1px solid var(--border);
    border-radius: 6px;
    padding: 0.55rem 0.7rem;
  }
  [role='listbox'] {
    display: flex;
    flex-direction: column;
  }
  h3 {
    text-transform: uppercase;
    letter-spacing: 0.04em;
    color: var(--muted);
    margin: 0.45rem 0 0.15rem 0.5rem;
    font-size: 0.8rem;
  }
  [role='option'] {
    padding: 0.25rem 0.6rem;
    border-radius: 4px;
    font-size: 0.88rem;
    white-space: pre;
    cursor: pointer;
  }
  [role='option'].on {
    background: var(--column);
    box-shadow: inset 3px 0 0 var(--accent);
  }
  .hint {
    margin: 0.3rem 0 0;
    font-size: 0.75rem;
    color: var(--muted);
  }
  kbd {
    font-family: ui-monospace, monospace;
    font-size: 0.74rem;
    border: 1px solid var(--border);
    border-radius: 4px;
    padding: 0 0.35rem;
    background: var(--bg);
    color: var(--text);
  }
</style>
