<script lang="ts">
  import { THIS_MAC } from './computer'
  import { tileColor, tileLetter } from './theme'
  import type { ComputerEntry } from './types'

  let {
    computers,
    shown,
    onpick,
    onadd,
    onremove,
    compact = false,
  }: {
    /** This Mac first, then those of computers.toml. */
    computers: ComputerEntry[]
    /** The computer whose board is shown: `this Mac` or another's name. */
    shown: string
    onpick: (name: string) => void
    onadd: () => void
    onremove: (name: string) => void
    /** The folded rail: one tile per computer. */
    compact?: boolean
  } = $props()

  /** The words after a computer's name: where it is and how its link is. */
  function note(c: ComputerEntry): string {
    if (c.local) return 'local'
    if (c.state === 'error') return 'unreachable'
    if (c.state === 'connected') return 'ssh · connected'
    if (c.state === 'connecting') return 'ssh · connecting'
    return 'ssh'
  }
  const tone = (c: ComputerEntry) => (c.local || c.state === 'connected' ? 'on' : c.state === 'error' ? 'bad' : 'idle')
  const title = (c: ComputerEntry) => (c.local ? 'this computer' : [c.ssh, c.error].filter(Boolean).join(' — '))
</script>

<nav class="computers" class:compact aria-label="Computers">
  {#if compact}
    {#each computers as c (c.name)}
      <button
        type="button"
        class="ctile"
        class:on={shown === c.name}
        aria-pressed={shown === c.name}
        aria-label={`computer ${c.name}`}
        title={c.name}
        onclick={() => onpick(c.name)}
      >
        <span class="tile" style:background={c.local ? 'var(--faint)' : tileColor(c.name)}>{c.local ? '⌂' : tileLetter(c.name)}</span>
      </button>
    {/each}
  {:else}
    <div class="head">computers</div>
    {#each computers as c (c.name)}
      <div class="row" class:on={shown === c.name}>
        <button
          type="button"
          class="pick"
          data-computer={c.name}
          aria-pressed={shown === c.name}
          title={title(c)}
          onclick={() => onpick(c.name)}
        >
          <span class="dot {tone(c)}">●</span>
          <span class="name">{c.name}</span>
          <span class="note {tone(c)}">{note(c)}</span>
        </button>
        {#if c.name !== THIS_MAC}
          <button type="button" class="rm" aria-label={`remove computer ${c.name}`} title="remove from the list" onclick={() => onremove(c.name)}>×</button>
        {/if}
      </div>
    {/each}
    {#if computers[0]?.computers_error}<p class="err" title={computers[0].computers_error}>{computers[0].computers_error}</p>{/if}
    <button type="button" class="new" onclick={onadd}>+ add computer</button>
  {/if}
</nav>

<style>
  .computers {
    display: flex;
    flex-direction: column;
    padding: 8px 4px 0;
  }
  .computers.compact {
    padding: 6px 0 6px;
    gap: 4px;
    border-bottom: 1px solid var(--faint-line);
  }
  .head {
    color: var(--faint);
    padding: 0 4px 2px;
  }
  .row {
    display: flex;
    align-items: center;
  }
  .row.on {
    background: var(--sel);
  }
  .pick,
  .new {
    display: flex;
    align-items: center;
    gap: 6px;
    text-align: left;
    padding: 1px 4px;
    color: var(--text);
    min-width: 0;
  }
  .pick {
    flex: 1;
  }
  .name {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .on .name {
    color: var(--bright);
    font-weight: 700;
  }
  .note {
    color: var(--faint);
    white-space: nowrap;
  }
  .dot.on {
    color: var(--done);
  }
  .dot.idle {
    color: var(--faint);
  }
  .dot.bad,
  .note.bad {
    color: var(--fail);
  }
  .rm {
    padding: 0 6px;
    color: var(--faint);
    opacity: 0;
  }
  .row:hover .rm,
  .row:focus-within .rm {
    opacity: 1;
  }
  .new {
    margin-top: 2px;
    color: var(--faint);
  }
  .err {
    color: var(--fail);
    padding: 0 4px;
    margin: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .ctile {
    display: flex;
    justify-content: center;
    padding: 2px 0;
  }
  .ctile.on {
    background: var(--sel);
  }
  .ctile .tile {
    display: inline-grid;
    place-items: center;
    width: 18px;
    height: 16px;
    border-radius: 3px;
    color: #161616;
    font-weight: 700;
    font-size: 11px;
  }
</style>
