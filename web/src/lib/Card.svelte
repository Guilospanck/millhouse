<script lang="ts">
  import { answerTicket } from './api'
  import { flagLabel, safePrUrl, stepTitle } from './board'
  import { answerText } from './question'
  import type { Context, Ticket } from './types'

  let {
    ticket,
    problems,
    context = null,
    selected = false,
    step = null,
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
    step?: string | null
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
      ghost.style.cssText = `position:fixed;top:-1000px;left:0;width:${r.width}px;transform:rotate(-2deg);outline:2px dashed var(--accent);box-shadow:0 10px 24px #00000055`
      document.body.appendChild(ghost)
      e.dataTransfer.setDragImage(ghost, e.clientX - r.left, e.clientY - r.top)
      setTimeout(() => ghost.remove(), 0)
    }
    ondragbegin()
  }

  let typed = $state('')
  let sending = $state(false)
  let error = $state('')

  async function send(choice: string | null) {
    const text = answerText(choice, typed)
    if (text === null) {
      error = 'Type an answer of 1 to 4000 characters.'
      return
    }
    sending = true
    error = ''
    try {
      await answerTicket(ticket.id, text)
      typed = ''
    } catch (e) {
      error = e instanceof Error ? e.message : String(e)
    } finally {
      sending = false
    }
  }
</script>

<div class="wrap">
  <button
    class="card"
    class:selected
    class:dragging
    draggable="true"
    ondragstart={dragStart}
    ondragend={ondragfinish}
    onclick={() => onselect(ticket.id)} type="button">
    <span class="head">
      <span class="prio {ticket.priority}" title="Priority: {ticket.priority}"></span>
      <span class="title" class:untitled={!ticket.title}>{ticket.title || '(untitled)'}</span>
    </span>
    <span class="meta">
      <span class="id">{ticket.id}</span>
      {#if ticket.project}<span>{ticket.project}</span>{/if}
      {#if context}<span class="badge {context}">{context}</span>{/if}
      {#if safePrUrl(ticket.pr_url)}
        <!-- svelte-ignore a11y_no_static_element_interactions -->
        <a
          class="badge pr"
          href={safePrUrl(ticket.pr_url)}
          target="_blank"
          rel="noopener noreferrer"
          onclick={(e) => e.stopPropagation()}>PR</a
        >
      {/if}
      {#if problems.length > 0}
        <span class="badge warn" title={problems.join(', ')}>{flagLabel(problems)}</span>
      {/if}
    </span>
    {#if ticket.status === 'working' && step}
      <span class="step" title={stepTitle(step)}>{step}</span>
    {/if}
    {#if ticket.tags.length > 0}
      <span class="tags">
        {#each ticket.tags as tag (tag)}<span class="tag">{tag}</span>{/each}
      </span>
    {/if}
  </button>
  {#if ticket.status === 'needs_you' && ticket.question}
    <div class="ask">
      <p class="question">{ticket.question.text}</p>
      {#if ticket.question.choices.length > 0}
        <div class="choices">
          {#each ticket.question.choices as choice, i (i)}
            <button type="button" class="choice" disabled={sending} onclick={() => send(choice)}
              >{choice}</button
            >
          {/each}
        </div>
      {/if}
      <textarea
        rows="2"
        placeholder="Your answer"
        aria-label="Your answer"
        bind:value={typed}
        disabled={sending}
      ></textarea>
      <button type="button" class="send" disabled={sending} onclick={() => send(null)}>Send</button>
      {#if error}<p class="error" role="alert">{error}</p>{/if}
    </div>
  {/if}
</div>

<style>
  .wrap {
    display: flex;
    flex-direction: column;
    gap: 0.3rem;
  }
  .ask {
    display: flex;
    flex-direction: column;
    gap: 0.4rem;
    padding: 0.6rem 0.7rem;
    border: 1px solid var(--accent);
    border-radius: 6px;
    background: var(--card);
    min-width: 0;
  }
  .question {
    margin: 0;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  .choices {
    display: flex;
    flex-direction: column;
    gap: 0.3rem;
  }
  .choice,
  .send {
    padding: 0.3rem 0.5rem;
    border: 1px solid var(--border);
    border-radius: 6px;
    background: var(--card);
    color: inherit;
    font: inherit;
    text-align: left;
    overflow-wrap: anywhere;
    cursor: pointer;
  }
  .send {
    align-self: flex-start;
  }
  .choice:hover,
  .send:hover {
    border-color: var(--accent);
  }
  textarea {
    width: 100%;
    box-sizing: border-box;
    font: inherit;
    resize: vertical;
  }
  .error {
    margin: 0;
    font-size: 0.78rem;
    color: #b42318;
    overflow-wrap: anywhere;
  }
  .step {
    font-size: 0.75rem;
    color: var(--muted, inherit);
    font-family: ui-monospace, monospace;
    overflow-wrap: anywhere;
  }
  .card {
    display: flex;
    flex-direction: column;
    gap: 0.4rem;
    width: 100%;
    text-align: left;
    padding: 0.6rem 0.7rem;
    border: 1px solid var(--border);
    border-radius: 6px;
    background: var(--card);
    color: inherit;
    font: inherit;
    cursor: pointer;
  }
  .card:hover,
  .card.selected {
    border-color: var(--accent);
  }
  .card.dragging {
    opacity: 0.35;
  }
  .head {
    display: flex;
    gap: 0.5rem;
    align-items: baseline;
  }
  .title {
    font-weight: 600;
    overflow-wrap: anywhere;
  }
  .untitled {
    font-style: italic;
    color: var(--muted);
  }
  .prio {
    flex: none;
    width: 0.6rem;
    height: 0.6rem;
    border-radius: 50%;
    background: var(--muted);
  }
  .prio.urgent {
    background: #d92d20;
  }
  .prio.high {
    background: #f79009;
  }
  .prio.normal {
    background: #2e90fa;
  }
  .prio.low {
    background: #98a2b3;
  }
  .meta,
  .tags {
    display: flex;
    flex-wrap: wrap;
    gap: 0.35rem;
    font-size: 0.78rem;
    color: var(--muted);
  }
  .id {
    font-family: ui-monospace, monospace;
  }
  .badge,
  .tag {
    padding: 0 0.4rem;
    border-radius: 999px;
    border: 1px solid var(--border);
  }
  .badge.work {
    color: #2e90fa;
    border-color: #2e90fa;
  }
  .badge.personal {
    color: #7a5af8;
    border-color: #7a5af8;
  }
  .badge.pr {
    color: var(--accent);
    border-color: var(--accent);
    text-decoration: none;
  }
  .badge.warn {
    color: #b54708;
    border-color: #f79009;
    background: rgba(247, 144, 9, 0.12);
  }
</style>
