<script lang="ts">
  import Card from './Card.svelte'
  import { LANE_TONE, laneWeights } from './lanes'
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
  const weights = $derived(
    laneWeights(Object.fromEntries(STATUSES.map((s) => [s, groups[s].length])) as Record<Status, number>),
  )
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
      class="lane"
      class:ok={mark === 'ok'}
      class:no={mark === 'no'}
      style="flex: {weights[status]} 1 0"
      aria-label={STATUS_LABELS[status]}
      ondragover={(e) => over(e, status)}
      ondrop={(e) => drop(e, status)}
    >
      <h2>
        <span class="label tone-{LANE_TONE[status]}">{STATUS_LABELS[status].toLowerCase()}</span>
        <span class="count">{groups[status].length}</span>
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
            entry={runner?.tickets?.find((x) => x.id === ticket.id) ?? null}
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
    margin: 0 0 8px;
    padding: 4px 8px;
    border: 1px solid var(--fail);
    border-radius: 4px;
  }
  .banner.notice {
    border-color: var(--needs);
  }
  .banner ul {
    margin: 0.3rem 0 0;
    padding-left: 1.2rem;
  }
  .board {
    display: flex;
    gap: 8px;
    align-items: stretch;
    min-width: 0;
    min-height: 100%;
  }
  .lane {
    container-type: inline-size;
    min-width: 9ch;
    display: flex;
    flex-direction: column;
  }
  .lane.ok {
    outline: 1px dashed var(--done);
    outline-offset: 2px;
  }
  .lane.no {
    outline: 1px dashed var(--fail);
    outline-offset: 2px;
  }
  .refusal {
    margin: 0 0 4px;
    color: var(--fail);
  }
  h2 {
    margin: 0 0 4px;
    font: inherit;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .label {
    font-weight: 700;
  }
  .tone-text {
    color: var(--text);
  }
  .tone-work {
    color: var(--work);
  }
  .tone-needs {
    color: var(--needs);
  }
  .tone-review {
    color: var(--review);
  }
  .tone-fail {
    color: var(--fail);
  }
  .tone-done {
    color: var(--done);
  }
  .count {
    color: var(--faint);
  }
  .cards {
    display: flex;
    flex-direction: column;
    gap: 6px;
    min-width: 0;
  }
</style>
