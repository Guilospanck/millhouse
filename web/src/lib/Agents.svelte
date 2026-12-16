<script lang="ts">
  import { groupStarts, MARK_GLYPH, stepName } from './agents'
  import type { AgentMark, AgentRow } from './agents'
  import Pane from './Pane.svelte'
  import Terminal from './LazyTerminal.svelte'

  let {
    rows,
    focused = false,
    sel,
    selComputer,
    inSession,
    refocus = 0,
    onselect,
    onenter,
    onleave,
    onflash,
    compact = false,
    ontoggle,
    onhide,
  }: {
    rows: AgentRow[]
    focused?: boolean
    sel: string | null
    /** The computer whose board is shown: the selected agent is that computer's. */
    selComputer: string
    inSession: boolean
    /** Bumped to give the session terminal the keyboard back. */
    refocus?: number
    onselect: (computer: string, id: string) => void
    onenter: () => void
    onleave: () => void
    onflash: (t: string) => void
    /** One line: `glyph id step` per agent, no terminal. */
    compact?: boolean
    /** The `= expand` / `= collapse` toggle of the narrow layout. */
    ontoggle?: () => void
    /** The `=` key in the title of the wide layout: hide the part. */
    onhide?: () => void
  } = $props()

  let listEl = $state<HTMLDivElement>()
  const starts = $derived(groupStarts(rows))
  const current = $derived(rows.find((r) => r.ticket === sel && r.computer === selComputer) ?? null)
  const isSel = (r: AgentRow) => r.ticket === sel && r.computer === selComputer
  const COLOR: Record<AgentMark, string> = {
    working: 'var(--work)',
    needs_you: 'var(--needs)',
    preparing: 'var(--review)',
    idle: 'var(--faint)',
  }

  const placeholder = (r: AgentRow) =>
    r.onClaudeStep ? "the agent's session is starting…" : `the agent starts when ${stepName(r.stepLine)} is done`

  /** The list takes the focus (after leaving the session) so j/k work at once. */
  export function focusList() {
    listEl?.focus()
  }

  /** A click selects; a click made by Enter or Space on the focused row (no pointer) also enters. */
  function pick(e: MouseEvent, computer: string, id: string) {
    onselect(computer, id)
    if (e.detail === 0) onenter()
  }
</script>

<Pane title={compact ? `agents ${rows.length}` : 'agents'} {focused} class="agentspane">
  {#snippet right()}{#if ontoggle}<button type="button" class="toggle" aria-expanded={!compact} onclick={ontoggle}>= {compact ? 'expand' : 'collapse'}</button>{:else if onhide}<button type="button" class="toggle" title="hide the agents part (=)" aria-label="Hide the agents part" onmousedown={(e) => e.preventDefault()} onclick={(e) => { e.stopPropagation(); onhide() }}>=</button>{:else}={/if}{/snippet}
  {#if compact}
    <div class="strip" role="list" aria-label="Agents">
      {#if rows.length === 0}<span class="none">no agents</span>{/if}
      {#each rows as r (`${r.computer}|${r.ticket}`)}
        <button type="button" class="chip" data-row={`${r.computer}|${r.ticket}`} class:on={isSel(r)} aria-pressed={isSel(r)} onclick={() => onselect(r.computer, r.ticket)}>
          <span style:color={COLOR[r.mark]}>{MARK_GLYPH[r.mark]}</span> <span class="id">{r.ticket}</span> <span class="cstep" title={r.stepLine}>{r.stepLine}</span>
        </button>
      {/each}
    </div>
  {:else}
  <div class="agents">
    <div class="list-col">
      <div class="list" role="list" aria-label="Agents" tabindex="-1" bind:this={listEl}>
        {#if rows.length === 0}<p class="none">no agents</p>{/if}
        {#each rows as r, i (`${r.computer}|${r.ticket}`)}
          {#if starts.has(i)}<h3>{r.computer} › {r.project}</h3>{/if}
          <button type="button" class="agent" data-row={`${r.computer}|${r.ticket}`} class:on={isSel(r)} aria-pressed={isSel(r)} onclick={(e) => pick(e, r.computer, r.ticket)}>
            <span class="line1">
              <span class="glyph" style:color={COLOR[r.mark]}>{MARK_GLYPH[r.mark]}</span>
              <span class="id">{r.ticket}</span>
              <span class="title" title={r.title}>{r.title}</span>
            </span>
            <span class="step" title={r.stepLine}>{r.stepLine}</span>
          </button>
        {/each}
      </div>
    </div>
    <div class="pane">
      {#if current}
        <div class="pane-head">
          <span style:color={COLOR[current.mark]}>{MARK_GLYPH[current.mark]}</span>
          <span class="full">{current.ticket}</span>
          <span class="title" title={current.title}>{current.title}</span>
          <span class="grow"></span>
          {#if inSession}
            <button type="button" class="leave" onclick={onleave}>Leave <kbd>ctrl-]</kbd></button>
          {/if}
        </div>
        {#key current.ticket}
          {#if current.hasSession}
            <Terminal id={current.ticket} active focused={inSession} {refocus} {onleave} {onenter} {onflash} />
          {:else}
            <p class="placeholder">{placeholder(current)}</p>
          {/if}
        {/key}
      {:else}
        <p class="placeholder">no agent selected</p>
      {/if}
    </div>
  </div>
  {/if}
</Pane>

<style>
  .agents {
    height: 100%;
    box-sizing: border-box;
    padding: 10px 0 6px 8px;
    display: grid;
    grid-template-columns: 230px minmax(0, 1fr);
  }
  .list-col {
    min-height: 0;
    display: flex;
    flex-direction: column;
    padding-right: 8px;
  }
  .list {
    display: flex;
    flex-direction: column;
    outline: none;
    min-height: 0;
    overflow-y: auto;
  }
  .list:focus-visible {
    outline: 1px solid var(--focus);
    outline-offset: 1px;
  }
  h3 {
    margin: 4px 0 0;
    font: inherit;
    color: var(--faint);
    white-space: nowrap;
  }
  h3:first-child {
    margin-top: 0;
  }
  .agent {
    display: flex;
    flex-direction: column;
    text-align: left;
    padding: 0 4px;
    min-width: 0;
    color: var(--text);
  }
  .agent.on {
    background: var(--sel);
    color: var(--bright);
  }
  .line1 {
    display: flex;
    gap: 6px;
    min-width: 0;
    white-space: nowrap;
  }
  .glyph {
    flex: none;
  }
  .id {
    flex: none;
  }
  .title {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .step {
    padding-left: 14px;
    color: var(--faint);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .strip {
    height: 100%;
    box-sizing: border-box;
    padding: 0 8px;
    display: flex;
    align-items: center;
    gap: 14px;
    overflow: hidden;
    white-space: nowrap;
  }
  .chip {
    display: flex;
    gap: 6px;
    min-width: 0;
    padding: 0 4px;
    color: var(--text);
  }
  .chip.on {
    background: var(--sel);
    color: var(--bright);
  }
  .cstep {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    color: var(--faint);
  }
  .toggle {
    color: var(--faint);
  }
  .toggle:hover {
    color: var(--bright);
  }
  .pane {
    min-width: 0;
    min-height: 0;
    display: flex;
    flex-direction: column;
    gap: 4px;
    padding-right: 8px;
  }
  .pane :global(.terminal) {
    flex: 1;
    min-height: 0;
  }
  .pane :global(.screen) {
    flex: 1;
    height: auto;
    max-height: none;
    min-height: 0;
  }
  .pane-head {
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
  }
  .full {
    color: var(--bright);
    font-weight: 700;
    flex: none;
  }
  .grow {
    flex: 1;
  }
  .leave {
    flex: none;
    padding: 0 6px;
    border: 1px solid var(--faint-line);
    border-radius: 3px;
    color: var(--text);
  }
  .placeholder,
  .none {
    margin: 4px 0;
    color: var(--faint);
  }
  @media (width < 700px) {
    .agents {
      grid-template-columns: minmax(0, 1fr);
    }
  }
</style>
