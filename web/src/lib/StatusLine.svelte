<script lang="ts">
  import type { WebAction } from './keymap'
  import type { StatusHint } from './status-line'

  let {
    counts,
    cost,
    flash,
    hints,
    notify,
    onnotify,
    onhint,
  }: {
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
    <span class="needs" class:zero={counts.needs === 0}>◉ {counts.needs} needs you</span>
    <span class="work">● {counts.working} working</span>
    <span class="cost">{cost} today</span>
  </span>
  <span class="flash" role="status">{flash ?? ''}</span>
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
  .status {
    grid-column: 1 / -1;
    grid-row: 3;
    display: flex;
    align-items: center;
    gap: 16px;
    min-width: 0;
    white-space: nowrap;
    overflow: hidden;
  }
  .left,
  .right {
    display: flex;
    gap: 14px;
    flex: none;
  }
  .flash {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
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
