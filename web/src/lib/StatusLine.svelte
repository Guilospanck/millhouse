<script lang="ts">
  import { tick } from 'svelte'
  import type { WebAction } from './keymap'
  import type { StatusHint } from './status-line'

  let {
    computer,
    counts,
    cost,
    flash,
    warning = null,
    onwarning = () => {},
    search = '',
    hints,
    notify,
    onnotify,
    onhint,
  }: {
    /** The computer whose board is shown (`this Mac` or another's name), named as the terminal app does. */
    computer: string
    counts: { needs: number; working: number }
    cost: string
    flash: string | null
    /** A bad Claude token's warning (`claudeTokenWarning`), after the computer as in the terminal app. */
    warning?: string | null
    /** A click on the warning: the Claude token box. */
    onwarning?: () => void
    /** The board's search, shown as `/ text` while it has text. */
    search?: string
    hints: StatusHint[]
    notify: boolean
    onnotify: () => void
    onhint: (a: WebAction) => void
  } = $props()

  let right = $state<HTMLElement>()
  /** How many pairs are left out from the front so the rest fits (`fit_hint`): the last ones stay. */
  let dropped = $state(0)
  let width = $state(0)
  const shown = $derived(hints.slice(dropped))

  $effect(() => {
    void hints.map((h) => h.keys + h.text).join()
    void width
    void flash
    void search
    dropped = 0
    let live = true
    void (async () => {
      await tick()
      while (live && right && right.scrollWidth > right.clientWidth + 1 && dropped < hints.length) {
        dropped++
        await tick()
      }
    })()
    return () => (live = false)
  })
</script>

<svelte:window bind:innerWidth={width} />

<footer class="status">
  <span class="left">
    <span class="needs" class:zero={counts.needs === 0}>{counts.needs} need you</span>
    <span class="work">{counts.working} working</span>
    <span class="cost">{cost} today</span>
    <span class="computer" title="the computer whose board is shown">{computer}</span>
    {#if warning}<button type="button" class="warning" title="the agents' Claude token is not accepted: open the Claude token box" onclick={onwarning}>{warning}</button>{/if}
    {#if search}<span class="search">/ {search}</span>{/if}
  </span>
  <span class="flash-slot" role="status">
    {#if flash}<span class="flash" title={flash}>{flash}</span>{/if}
  </span>
  <span class="right" bind:this={right}>
    {#each shown as h (h.keys)}
      {#if h.action}
        {@const a = h.action}
        <button type="button" class="hint" onclick={() => onhint(a)}><kbd>{h.keys}</kbd> <span>{h.text}</span></button>
      {:else}
        <span class="hint"><kbd>{h.keys}</kbd> <span>{h.text}</span></span>
      {/if}
    {/each}
  </span>
  {#if notify}
    <button type="button" class="hint" onclick={onnotify}><span class="off">○ notify off</span></button>
  {/if}
</footer>

<style>
  .computer {
    color: var(--faint);
  }
  .search {
    color: var(--needs);
  }
  .warning {
    color: var(--needs);
    font-weight: bold;
    background: none;
    border: 0;
    padding: 0;
    font: inherit;
    cursor: pointer;
  }
  .status {
    grid-column: 1 / -1;
    grid-row: 3;
    display: flex;
    align-items: center;
    gap: 16px;
    min-width: 0;
    white-space: nowrap;
    overflow: visible;
    position: relative;
  }
  .left {
    display: flex;
    gap: 14px;
    flex: none;
  }
  .right {
    display: flex;
    gap: 14px;
    flex: 0 1 auto;
    min-width: 0;
    overflow: hidden;
  }
  .hint {
    flex: none;
  }
  .flash-slot {
    flex: 1;
    min-width: 0;
  }
  /* The whole text: a bar over the status line that grows upward and wraps. */
  .flash {
    position: absolute;
    z-index: 20;
    left: 0;
    right: 0;
    bottom: 0;
    box-sizing: border-box;
    padding: 2px 8px;
    white-space: normal;
    overflow-wrap: anywhere;
    background: var(--bg);
    border-top: 1px solid var(--frame);
    color: var(--bright);
  }
  .needs {
    color: var(--needs);
  }
  .needs.zero {
    color: var(--faint);
  }
  .work {
    color: var(--work);
  }
  .cost {
    color: var(--text);
  }
  .hint span {
    color: var(--faint);
  }
  button.hint:hover span {
    color: var(--text);
  }
  .off {
    color: var(--faint);
  }
</style>
