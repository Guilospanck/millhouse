<script lang="ts">
  import { listRuns, messageAgent, readSavedStep } from './api'
  import { applyEvent, canMessage, emptyLive, followLive, waitingText, type LiveRow, type LiveState } from './live'
  import type { SavedRun, SavedStep, Status } from './types'

  let { id, status }: { id: string; status: Status } = $props()

  const following = $derived(status === 'working' || status === 'needs_you')

  let view = $state<LiveState>(emptyLive())
  let stopped = $state<string | null>(null)
  let runs = $state<SavedRun[]>([])
  let opened = $state<{ run: string; step: SavedStep } | null>(null)
  let next = $state<number | null>(null)
  let error = $state<string | null>(null)
  let draft = $state('')
  let sending = $state(false)
  let sendError = $state<string | null>(null)

  async function send() {
    const text = draft.trim()
    if (!text || sending) return
    sending = true
    sendError = null
    try {
      await messageAgent(id, text)
      draft = ''
    } catch (e) {
      sendError = e instanceof Error ? e.message : String(e)
    } finally {
      sending = false
    }
  }

  function onKey(e: KeyboardEvent) {
    if (e.key === 'Enter' && !e.shiftKey && !e.isComposing) {
      e.preventDefault()
      void send()
    }
  }

  // Follow the stream while the ticket runs; the cleanup closes it when the ticket or the
  // status changes or the drawer closes.
  $effect(() => {
    const ticket = id
    if (!following) return
    view = emptyLive()
    stopped = null
    opened = null
    return followLive(ticket, (e) => (view = applyEvent(view, e)), {
      onStop: (why) => (stopped = why),
    })
  })

  // Otherwise list the saved steps.
  $effect(() => {
    const ticket = id
    if (following) return
    view = emptyLive()
    opened = null
    runs = []
    error = null
    let current = true
    listRuns(ticket)
      .then((r) => current && (runs = r))
      .catch((e: unknown) => current && (error = e instanceof Error ? e.message : String(e)))
    return () => {
      current = false
    }
  })

  async function open(run: string, step: SavedStep, more = false) {
    error = null
    if (!more) {
      view = emptyLive()
      next = null
    }
    opened = { run, step }
    try {
      const page = await readSavedStep(id, run, step.file, more ? view.lastSeq : 0)
      if (opened?.run !== run || opened.step !== step) return
      view = page.events.reduce(applyEvent, view)
      next = page.next
    } catch (e) {
      error = e instanceof Error ? e.message : String(e)
    }
  }

  // A resumed session's `end` event carries the whole session's cost. A saved step shows
  // the step's own cost from run.json, as the history line does; the live view says which.
  function endCost(session: number | null): string {
    if (opened) return opened.step.cost_usd != null ? `, ~$${opened.step.cost_usd.toFixed(2)}` : ''
    return session != null ? `, session cost ~$${session.toFixed(2)}` : ''
  }

  function label(r: LiveRow): string {
    const e = r.event
    switch (e.kind) {
      case 'tool':
        return `${e.tool}: ${e.summary}`
      case 'tool_result':
        return `${e.ok ? 'result' : 'error'}: ${e.head}`
      case 'text':
        return e.text
      case 'output':
        return e.stream === 'stderr' ? `stderr: ${e.text}` : e.text
      case 'end':
        return `end: ${e.outcome}${e.turns != null ? `, ${e.turns} turns` : ''}${endCost(e.cost_usd)}`
      case 'note':
        return `note: ${e.text}`
      case 'user':
        return `› ${e.text}`
      default:
        return ''
    }
  }
</script>

<section>
  <h3>Live</h3>
  {#if error}<p class="error" role="alert">{error}</p>{/if}
  {#if following}
    {#if view.step}
      <p class="muted">
        Step {view.step.index} of {view.step.total}: {view.step.name} (try {view.step.attempt})
      </p>
    {/if}
    {#if view.waiting}
      <p class="muted" role="status">{waitingText(view.waiting)}</p>
    {/if}
    {#if stopped === 'not_running'}
      <p class="muted">The runner is not running, so there is nothing to follow.</p>
    {:else if stopped === 'not_found'}
      <p class="muted">This ticket was not found.</p>
    {:else if stopped === 'unauthorized'}
      <p class="muted">No access token.</p>
    {/if}
  {:else if runs.length === 0 && !error}
    <p class="muted">No saved steps.</p>
  {:else}
    {#each runs as run (run.started)}
      <div class="run">
        <span class="muted">Run {run.started}</span>
        {#each run.steps as step (step.file)}
          <button
            type="button"
            class="step"
            aria-pressed={opened?.run === run.started && opened.step === step}
            onclick={() => open(run.started, step)}
          >
            {step.name} (try {step.attempt}){step.outcome ? `, ${step.outcome}` : ''}
          </button>
        {/each}
      </div>
    {/each}
    {#if opened && next != null}
      {@const o = opened}
      <button type="button" onclick={() => open(o.run, o.step, true)}>Load more</button>
    {/if}
  {/if}
  {#if view.rows.length > 0}
    <ol class="rows">
      {#each view.rows as row, i (i)}
        <li class:sub={row.depth === 1} class:bad={row.event.kind === 'tool_result' && !row.event.ok}>
          <span class="line">{label(row)}</span>
          {#if row.result}
            <span class="line result" class:bad={!row.result.ok}>
              {row.result.ok ? 'result' : 'error'}: {row.result.head}
            </span>
          {/if}
        </li>
      {/each}
    </ol>
  {/if}
  {#if canMessage(status, view.step)}
    <form onsubmit={(e) => (e.preventDefault(), send())}>
      <textarea
        rows="2"
        maxlength="4000"
        aria-label="Message to the agent"
        placeholder="Message the agent (Enter sends, Shift+Enter for a new line)"
        bind:value={draft}
        onkeydown={onKey}
      ></textarea>
      <button type="submit" disabled={sending || !draft.trim()}>Send</button>
      {#if sendError}<p class="error" role="alert">{sendError}</p>{/if}
    </form>
  {/if}
</section>

<style>
  section {
    display: flex;
    flex-direction: column;
    gap: 0.6rem;
  }
  h3 {
    margin: 0;
    font-size: 0.8rem;
    text-transform: uppercase;
    letter-spacing: 0.04em;
    color: var(--muted);
  }
  p {
    margin: 0;
  }
  .muted {
    font-size: 0.78rem;
    color: var(--muted);
  }
  .error {
    font-size: 0.85rem;
    color: #b42318;
  }
  form {
    display: flex;
    flex-direction: column;
    gap: 0.4rem;
    align-items: flex-start;
  }
  textarea {
    width: 100%;
    box-sizing: border-box;
    font: inherit;
    resize: vertical;
  }
  .run {
    display: flex;
    flex-direction: column;
    gap: 0.3rem;
  }
  .step[aria-pressed='true'] {
    font-weight: 600;
  }
  .rows {
    margin: 0;
    padding: 0;
    list-style: none;
    display: flex;
    flex-direction: column;
    gap: 0.35rem;
    max-height: 24rem;
    overflow-y: auto;
    font-family: ui-monospace, monospace;
    font-size: 0.78rem;
  }
  li {
    display: flex;
    flex-direction: column;
    border-left: 2px solid var(--border);
    padding-left: 0.4rem;
  }
  li.sub {
    margin-left: 1rem;
  }
  .line {
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  .result {
    color: var(--muted);
  }
  .bad {
    color: #b42318;
  }
</style>
