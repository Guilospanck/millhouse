<script lang="ts">
  import { groupStarts, MARK_GLYPH } from './agents'
  import type { AgentMark, AgentRow } from './agents'
  import Terminal from './Terminal.svelte'

  let {
    rows,
    sel,
    inSession,
    onselect,
    onenter,
    onleave,
    onflash,
  }: {
    rows: AgentRow[]
    sel: string | null
    inSession: boolean
    onselect: (id: string) => void
    onenter: () => void
    onleave: () => void
    onflash: (t: string) => void
  } = $props()

  let listEl = $state<HTMLDivElement>()
  const starts = $derived(groupStarts(rows))
  const current = $derived(rows.find((r) => r.ticket === sel) ?? null)
  const COLOR: Record<AgentMark, string> = {
    working: 'var(--add)',
    needs_you: 'var(--you)',
    preparing: 'var(--accent)',
    idle: 'var(--muted)',
  }

  /** `step_name` of the terminal app: the step line without its `i/n` and its try. */
  function stepName(line: string): string {
    const head = line.split(' · ')[0]
    const at = head.lastIndexOf(' ')
    return at >= 0 && head.slice(at + 1).includes('/') ? head.slice(0, at) : head
  }

  const placeholder = (r: AgentRow) =>
    r.onClaudeStep ? "the agent's session is starting…" : `the agent starts when ${stepName(r.stepLine)} is done`

  /** The list takes the focus (after leaving the session) so j/k work at once. */
  export function focusList() {
    listEl?.focus()
  }

  /** A click selects; a click made by Enter or Space on the focused row (no pointer) also enters. */
  function pick(e: MouseEvent, id: string) {
    onselect(id)
    if (e.detail === 0) onenter()
  }
</script>

<section aria-label="Agents" class="agents">
  <div class="list-col">
    <h2>Agents <span class="count">{rows.length}</span></h2>
    <div class="list" role="list" aria-label="Agents" tabindex="-1" bind:this={listEl}>
      {#if rows.length === 0}<p class="none">no agents</p>{/if}
      {#each rows as r, i (r.ticket)}
        {#if starts.has(i)}<h3>{r.project}</h3>{/if}
        <button type="button" class="agent" aria-pressed={r.ticket === sel} onclick={(e) => pick(e, r.ticket)}>
          <span class="glyph" style:color={COLOR[r.mark]}>{MARK_GLYPH[r.mark]}</span>
          <span class="id">{r.ticket.split('/').pop()}</span>
          <span class="title">{r.title}</span>
          <span class="step">{r.stepLine}</span>
        </button>
      {/each}
    </div>
  </div>
  <div class="pane">
    {#if current}
      <div class="pane-head">
        <span style:color={COLOR[current.mark]}>{MARK_GLYPH[current.mark]}</span>
        <span class="full">{current.ticket}</span>
        <span>{current.title}</span>
        <span class="step">{current.stepLine}</span>
        <span class="grow"></span>
        {#if inSession}
          <button type="button" class="leave" onclick={onleave}>
            <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M15 18l-6-6 6-6"></path></svg>
            Leave <kbd>ctrl-]</kbd>
          </button>
        {/if}
      </div>
      {#key current.ticket}
        {#if current.hasSession}
          <Terminal id={current.ticket} active focused={inSession} {onleave} {onenter} {onflash} />
        {:else}
          <p class="placeholder">{placeholder(current)}</p>
        {/if}
      {/key}
    {:else}
      <p class="placeholder">no agent selected</p>
    {/if}
  </div>
</section>

<style>
  .agents {
    flex: none;
    height: 330px;
    display: flex;
    gap: 0.8rem;
    margin-top: 1rem;
    background: var(--column);
    border-radius: 8px;
    padding: 0.6rem;
    box-sizing: border-box;
  }
  .list-col {
    width: 420px;
    flex: none;
    display: flex;
    flex-direction: column;
    border-right: 1px solid var(--border);
    padding-right: 0.6rem;
  }
  h2 {
    margin: 0;
    font-size: 0.95rem;
  }
  .count {
    color: var(--muted);
    font-weight: normal;
  }
  .list {
    display: flex;
    flex-direction: column;
    gap: 0.1rem;
    outline: none;
  }
  .list:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: 2px;
  }
  h3 {
    margin: 0.35rem 0 0.1rem 0.5rem;
    font-size: 0.72rem;
    text-transform: uppercase;
    letter-spacing: 0.04em;
    color: var(--muted);
  }
  .agent {
    display: flex;
    align-items: baseline;
    justify-content: space-between;
    gap: 0.4rem;
    padding: 0.25rem 0.5rem;
    font: inherit;
    font-size: 0.85rem;
    color: inherit;
    text-align: left;
    cursor: pointer;
    background: transparent;
    border: 0;
    border-radius: 3px;
  }
  .agent[aria-pressed='true'] {
    background: var(--column);
    box-shadow: inset 3px 0 0 var(--accent);
  }
  .glyph,
  .id,
  .step {
    flex: none;
    font-family: ui-monospace, Menlo, monospace;
  }
  .id {
    font-size: 0.78rem;
  }
  .step {
    font-size: 0.75rem;
    color: var(--muted);
  }
  .title {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .pane {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 0.4rem;
  }
  .pane :global(.terminal) {
    flex: 1;
    min-height: 0;
  }
  .pane :global(.screen) {
    flex: 1;
    height: auto;
    max-height: none;
    min-height: 10rem;
  }
  .list-col {
    min-height: 0;
  }
  .list {
    overflow-y: auto;
  }
  .pane-head {
    display: flex;
    align-items: center;
    gap: 0.6rem;
    padding-bottom: 0.4rem;
    border-bottom: 1px solid var(--border);
  }
  .full {
    font-family: ui-monospace, monospace;
    font-weight: 600;
  }
  .grow {
    flex: 1;
  }
  .leave {
    display: inline-flex;
    align-items: center;
    gap: 0.35rem;
    font: inherit;
    padding: 0.25rem 0.6rem;
    border-radius: 6px;
    border: 1px solid var(--border);
    background: var(--card);
    color: var(--text);
    cursor: pointer;
  }
  .placeholder,
  .none {
    margin: 0.5rem;
    color: var(--muted);
    font-size: 0.85rem;
  }
  kbd {
    font-family: ui-monospace, monospace;
    font-size: 0.72rem;
    opacity: 0.85;
  }
  @media (width < 700px) {
    .agents {
      height: auto;
      flex-direction: column;
    }
    .list-col {
      width: auto;
      border-right: 0;
      padding-right: 0;
    }
  }
</style>
