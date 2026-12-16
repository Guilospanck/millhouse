<script lang="ts">
  import { flagLabel, safePrUrl, stepTitle } from './board'
  import { LANE_TONE, cardMeta, cardState, prNumber } from './lanes'
  import type { Context, RunnerStep, Ticket } from './types'

  let {
    ticket,
    problems,
    context = null,
    selected = false,
    step = null,
    entry = null,
    dragging = false,
    onselect,
    ondragbegin = () => {},
    ondragfinish = () => {},
  }: {
    ticket: Ticket
    problems: string[]
    /** The context of the ticket's project, where it runs. */
    context?: Context | null
    selected?: boolean
    /** The full-size current-step line. */
    step?: string | null
    /** The runner's entry for this ticket. */
    entry?: RunnerStep | null
    /** This card is being dragged: the original is dimmed until the drop. */
    dragging?: boolean
    onselect: (id: string) => void
    ondragbegin?: () => void
    ondragfinish?: () => void
  } = $props()

  /** The drag image: a copy of the whole card with a dashed edge, held at the grab offset. */
  function dragStart(e: DragEvent) {
    const src = e.currentTarget as HTMLElement
    if (e.dataTransfer) {
      e.dataTransfer.effectAllowed = 'move'
      e.dataTransfer.setData('application/x-millhouse-card', ticket.id)
      const ghost = src.cloneNode(true) as HTMLElement
      const r = src.getBoundingClientRect()
      ghost.style.cssText = `position:fixed;top:-1000px;left:0;width:${r.width}px;transform:rotate(-2deg);outline:2px dashed var(--you);box-shadow:0 10px 24px #00000055`
      document.body.appendChild(ghost)
      e.dataTransfer.setDragImage(ghost, e.clientX - r.left, e.clientY - r.top)
      setTimeout(() => ghost.remove(), 0)
    }
    ondragbegin()
  }

  const state = $derived(cardState(ticket, entry))
  const pr = $derived(safePrUrl(ticket.pr_url))
  const prNum = $derived(prNumber(ticket.pr_url))
  const title = $derived(ticket.title || '(untitled)')
</script>

<button
  class="card"
  data-row={ticket.id}
  class:selected
  class:dragging
  style="--bar: var(--{LANE_TONE[ticket.status] === 'text' ? 'faint' : LANE_TONE[ticket.status]})"
  draggable="true"
  title={title}
  ondragstart={dragStart}
  ondragend={ondragfinish}
  onclick={() => onselect(ticket.id)}
  type="button">
  <span class="c-title" class:untitled={!ticket.title} title={title}
    >{#if problems.length > 0}<span class="mark" title={problems.join(', ')} aria-label="problems">⚠</span>{/if}{title}</span
  >
  <span class="c-state tone-{state.tone}">
    {#if state.spin}<span class="spin"></span>{:else}{state.glyph}{/if}
    {state.text}
  </span>
  <span class="c-meta" title={cardMeta(ticket)}>
    {cardMeta(ticket)}
    {#if context}<span class="ctx {context}">{context}</span>{/if}
    {#if pr}
      <!-- svelte-ignore a11y_no_static_element_interactions -->
      <a
        class="pr"
        href={pr}
        target="_blank"
        rel="noopener noreferrer"
        onclick={(e) => e.stopPropagation()}>PR{prNum === null ? '' : ` #${prNum}`} ↗</a
      >
    {/if}
  </span>
  {#if problems.length > 0}
    <span class="c-meta flag" title={problems.join(', ')}>{flagLabel(problems)}</span>
  {/if}
  {#if ticket.status === 'working' && step}
    <span class="c-meta" title={stepTitle(step)}>{step}</span>
  {/if}
</button>

<style>
  .card {
    position: relative;
    display: block;
    width: 100%;
    min-width: 0;
    box-sizing: border-box;
    text-align: left;
    padding: 2px 6px 3px 8px;
    border: 1px solid var(--frame);
    border-radius: 4px;
    color: var(--text);
    font: inherit;
    cursor: pointer;
  }
  .card::before {
    content: '';
    position: absolute;
    left: -1px;
    top: -1px;
    bottom: -1px;
    width: 3px;
    border-radius: 4px 0 0 4px;
    background: var(--bar);
  }
  .card:hover,
  .card.selected {
    border-color: var(--focus);
  }
  .card.dragging {
    opacity: 0.35;
  }
  .c-title {
    display: -webkit-box;
    -webkit-box-orient: vertical;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    overflow: hidden;
    text-overflow: ellipsis;
    font-family: var(--sans);
    color: var(--text);
    overflow-wrap: normal;
    word-break: normal;
    hyphens: none;
  }
  .card.selected .c-title {
    color: var(--bright);
    font-weight: 700;
  }
  .untitled {
    font-style: italic;
  }
  .c-state,
  .c-meta {
    display: none;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .c-meta {
    color: var(--faint);
  }
  .tone-needs {
    color: var(--needs);
  }
  .tone-work {
    color: var(--work);
  }
  .tone-review {
    color: var(--review);
  }
  .tone-done {
    color: var(--done);
  }
  .tone-fail {
    color: var(--fail);
  }
  .tone-faint {
    color: var(--faint);
  }
  .tone-text {
    color: var(--text);
  }
  .pr {
    color: var(--review);
    text-decoration: none;
  }
  .ctx.work {
    color: var(--work);
  }
  .ctx.personal {
    color: var(--review);
  }
  .flag,
  .mark {
    color: var(--code);
  }
  .mark {
    margin-right: 3px;
  }
  @container (min-width: 120px) {
    .c-title {
      -webkit-line-clamp: 1;
      line-clamp: 1;
      white-space: nowrap;
      text-overflow: ellipsis;
      display: block;
    }
    .c-state {
      display: block;
    }
  }
  @container (min-width: 210px) {
    .c-title {
      white-space: normal;
      display: -webkit-box;
      -webkit-line-clamp: 2;
      line-clamp: 2;
    }
    .c-meta {
      display: block;
    }
  }
</style>
