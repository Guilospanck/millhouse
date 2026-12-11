<script lang="ts">
  import type { WebAction } from './keymap'
  import type { StatusHint } from './status-line'

  let {
    computer = null,
    counts,
    cost,
    flash,
    hints,
    notify,
    onnotify,
    onhint,
  }: {
    /** Another computer whose board is shown; null for this Mac. */
    computer?: string | null
    counts: { needs: number; working: number }
    cost: string
    flash: string | null
    hints: StatusHint[]
    notify: boolean
    onnotify: () => void
    onhint: (a: WebAction) => void
  } = $props()
</script>

<footer class="status">
  <span class="left">
    {#if computer}<span class="on-computer" title="the board of another computer">⇄ {computer}</span>{/if}
    <span class="needs" class:zero={counts.needs === 0}>◉ {counts.needs} needs you</span>
    <span class="work">● {counts.working} working</span>
    <span class="cost">{cost} today</span>
  </span>
  <span class="flash-slot" role="status">
    {#if flash}<span class="flash" title={flash}>{flash}</span>{/if}
  </span>
  <span class="right">
    {#each hints as h (h.keys)}
      {#if h.action}
        {@const a = h.action}
        <button type="button" class="hint" onclick={() => onhint(a)}><kbd>{h.keys}</kbd> <span>{h.text}</span></button>
      {:else}
        <span class="hint"><kbd>{h.keys}</kbd> <span>{h.text}</span></span>
      {/if}
    {/each}
    {#if notify}
      <button type="button" class="hint" onclick={onnotify}><span class="off">○ notify off</span></button>
    {/if}
  </span>
</footer>

<style>
  .on-computer {
    color: var(--bg);
    background: var(--work);
    padding: 0 6px;
    border-radius: 3px;
    font-weight: 700;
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
  /* Narrow: keys only, so none is cut in half. */
  @media (width < 1200px) {
    .hint span:not(.off) {
      display: none;
    }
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
    color: var(--faint);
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
