<script lang="ts">
  import Card from './Card.svelte'
  import { brokenEntries, groupByStatus, runnerBanner, stepLine, STATUS_LABELS, STATUSES } from './board'
  import { columnMark, dropResult, liveDrag, refusalText, type CardDrag } from './drag'
  import { filterBySearch } from './jump'
  import { contextOf, filterByProject } from './projects'
  import type { ProjectEntry, RunnerStatus, Status, Ticket, TicketEntry } from './types'

  let {
    entries: all,
    projects = [],
    project = null,
    runner = null,
    search = '',
    selectedId = null,
    onselect,
    onnext = () => {},
    onpart = () => {},
    onmove = () => {},
  }: {
    entries: TicketEntry[]
    projects?: ProjectEntry[]
    project?: string | null
    runner?: RunnerStatus | null
    /** Only the tickets whose id or title contain this (case ignored). */
    search?: string
    selectedId?: string | null
    onselect: (id: string) => void
    /** The Next button of the Needs you column. */
    onnext?: () => void
    /** A click anywhere on the board. */
    onpart?: () => void
    /** A card dropped on a column that accepts it. */
    onmove?: (t: Ticket, to: Status) => void
  } = $props()

  let drag = $state<CardDrag | null>(null)

  function over(e: DragEvent, status: Status) {
    if (!drag) return // a file or anything else: not ours
    if (drag.from !== status) e.preventDefault() // lets the drop happen, and shows the refusal
    if (e.dataTransfer) e.dataTransfer.dropEffect = columnMark({ ...drag, over: status }, status) === 'no' ? 'none' : 'move'
    if (drag.over !== status) drag.over = status
  }

  function drop(e: DragEvent, status: Status) {
    if (!drag) return
    const id = drag.id
    const ticket = Object.values(groups)
      .flat()
      .find((t) => t.id === id)
    e.preventDefault()
    drag.over = status
    const to = dropResult(drag)
    drag = null
    if (to && ticket) onmove(ticket, to)
  }

  // A card redrawn mid-drag (its status changed elsewhere) never gets its `dragend`.
  $effect(() => {
    const next = liveDrag(
      drag,
      all.flatMap((e) => (e.kind === 'ok' ? [e.ticket] : [])),
    )
    if (next !== drag) drag = null
  })

  const entries = $derived(filterBySearch(filterByProject(all, project), search))
  const groups = $derived(groupByStatus(entries))
  const broken = $derived(brokenEntries(entries))
  const runnerText = $derived(runnerBanner(runner))
  const problemsById = $derived(
    new Map(entries.flatMap((e) => (e.kind === 'ok' ? [[e.ticket.id, e.problems] as const] : []))),
  )
</script>

{#if runnerText}
  <div class="banner notice" role="status">{runnerText}</div>
{/if}

{#if broken.length > 0}
  <div class="banner" role="alert">
    <strong>{broken.length} broken ticket {broken.length === 1 ? 'file' : 'files'}</strong>
    <ul>
      {#each broken as b (b.id)}
        <li><code>{b.id}</code>: {b.error}</li>
      {/each}
    </ul>
  </div>
{/if}

<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
<div class="board" onclick={onpart}>
  {#each STATUSES as status (status)}
    {@const mark = columnMark(drag, status)}
    <!-- svelte-ignore a11y_no_static_element_interactions -->
    <section
      class="column"
      class:you={status === 'needs_you'}
      class:ok={mark === 'ok'}
      class:no={mark === 'no'}
      aria-label={STATUS_LABELS[status]}
      ondragover={(e) => over(e, status)}
      ondrop={(e) => drop(e, status)}
    >
      <h2>
        {STATUS_LABELS[status]} <span class="count">{groups[status].length}</span>
        {#if status === 'needs_you'}
          <button type="button" class="next" title="next ticket that needs you (n)" onclick={onnext}>
            Next &#8595; <kbd>n</kbd>
          </button>
        {/if}
      </h2>
      {#if mark === 'no' && drag}
        <p class="refusal" role="status">{refusalText(drag)}</p>
      {/if}
      <div class="cards">
        {#each groups[status] as ticket (ticket.id)}
          <Card
            {ticket}
            problems={problemsById.get(ticket.id) ?? []}
            context={contextOf(projects, ticket.project)}
            selected={ticket.id === selectedId}
            step={stepLine(runner, ticket.id)}
            dragging={drag?.id === ticket.id}
            {onselect}
            ondragbegin={() => (drag = { id: ticket.id, from: ticket.status, hasPr: !!ticket.pr_url, over: null })}
            ondragfinish={() => (drag = null)}
          />
        {/each}
      </div>
    </section>
  {/each}
</div>

<style>
  .banner {
    margin: 0 0 1rem;
    padding: 0.6rem 0.9rem;
    border: 1px solid #d92d20;
    border-radius: 6px;
    background: rgba(217, 45, 32, 0.1);
  }
  .banner.notice {
    border-color: #b54708;
    background: rgba(181, 71, 8, 0.1);
  }
  .banner ul {
    margin: 0.3rem 0 0;
    padding-left: 1.2rem;
  }
  .board {
    display: grid;
    grid-auto-flow: column;
    grid-auto-columns: minmax(16rem, 1fr);
    gap: 0.9rem;
    overflow-x: auto;
    align-items: start;
    padding-bottom: 0.5rem;
  }
  .column {
    background: var(--column);
    border-radius: 8px;
    padding: 0.6rem;
    min-width: 0;
  }
  .column.you {
    box-shadow: inset 0 3px 0 var(--you);
  }
  .column.ok {
    box-shadow: inset 0 0 0 2px var(--add);
    outline: 2px dashed var(--add);
    outline-offset: 3px;
  }
  .column.no {
    box-shadow: inset 0 0 0 2px var(--del);
    outline: 2px dashed var(--del);
    outline-offset: 3px;
  }
  .refusal {
    margin: 0 0 0.5rem;
    padding: 0.3rem 0.5rem;
    border: 1px solid var(--del);
    border-radius: 4px;
    background: var(--card);
    color: var(--del);
    font-size: 0.78rem;
  }
  .next {
    float: right;
    font: inherit;
    font-size: 0.72rem;
    padding: 0.05rem 0.5rem;
    text-transform: none;
    letter-spacing: 0;
    border: 1px solid var(--you);
    border-radius: 6px;
    background: var(--card);
    color: var(--you);
    cursor: pointer;
  }
  .next kbd {
    font-family: ui-monospace, monospace;
  }
  h2 {
    margin: 0 0 0.6rem;
    font-size: 0.85rem;
    text-transform: uppercase;
    letter-spacing: 0.04em;
    color: var(--muted);
  }
  .count {
    margin-left: 0.3rem;
    font-weight: 400;
  }
  .cards {
    display: flex;
    flex-direction: column;
    gap: 0.5rem;
  }
</style>
