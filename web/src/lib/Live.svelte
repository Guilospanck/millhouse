<script lang="ts">
  import Cycle from './Cycle.svelte'
  import Toggle from './Toggle.svelte'
  import { untrack } from 'svelte'
  import Terminal from './LazyTerminal.svelte'
  import { handBack, listRuns, messageAgent, readSavedStep, setAskBefore } from './api'
  import Pane from './Pane.svelte'
  import {
    agentsOf,
    applyEvent,
    collapse,
    emptyComposer,
    emptyLive,
    followLive,
    headerRight,
    hhmm,
    inputHint,
    isBlank,
    messageNotice,
    messageStatus,
    pendingSent,
    restartSends,
    promptRows,
    rowKey,
    stepKey,
    steeringText,
    submitDraft,
    TODO_GLYPH,
    took,
    waitingText,
    type AgentItem,
    type LiveRow,
    type LiveState,
    type SentMsg,
  } from './live'
  import { addImages, dataUrl, imageLabel, notesOf, type ImageNote } from './images'
  import { blocks, type Inline } from './markdown'
  import Picker from './Picker.svelte'
  import type { Chat, Mode, SavedRun, SavedStep, Status } from './types'

  let {
    id,
    status,
    title = null,
    spent = null,
    chat = null,
    active = false,
    onsent = () => {},
  }: {
    id: string
    /** The ticket's title, for the header. */
    title?: string | null
    /** What the run has cost so far (the runner's `spent_usd`). */
    spent?: number | null
    status: Status
    /** The runner's chat for this ticket. */
    chat?: Chat | null
    /** The runner has an entry for this ticket. */
    active?: boolean
    /** Called after a message went in, was queued or started a run: the parent refreshes the runner status. */
    onsent?: () => void
  } = $props()

  const following = $derived(status === 'working' || status === 'needs_you' || active)

  let view = $state<LiveState>(emptyLive())
  // The Claude Code session beside the steps: a Claude step, or a kept session (the runner has a chat).
  const hasSession = $derived(following && (!!view.step?.claude || chat != null))
  let tab = $state<'claude' | 'steps'>('claude')
  let stopped = $state<string | null>(null)
  let runs = $state<SavedRun[]>([])
  let opened = $state<{ run: string; step: SavedStep } | null>(null)
  let next = $state<number | null>(null)
  let error = $state<string | null>(null)
  let composer = $state(emptyComposer(''))
  let mode = $state<Mode>('follow_up')
  let selected = $state('main')
  // Messages sent that the transcript has not replayed yet.
  let sent = $state<SentMsg[]>([])
  // Rows whose result is shown whole, by row key; cleared when a new step starts.
  let expanded = $state<Record<string, boolean>>({})
  // Step prompts unfolded, by row index.
  let promptOpen = $state<Record<number, boolean>>({})
  let now = $state(Date.now())
  const stepId = $derived(stepKey(view.step))
  $effect(() => {
    void stepId
    expanded = {}
  })

  // A new ticket starts with an empty message box, the main agent and no sent messages.
  $effect(() => {
    composer = emptyComposer(id)
    mode = 'follow_up'
    selected = 'main'
    sent = []
    promptOpen = {}
  })

  // Agent times tick while something runs.
  $effect(() => {
    if (!following) return
    const timer = setInterval(() => (now = Date.now()), 1000)
    return () => clearInterval(timer)
  })

  // the ticket runs now: it is working and the runner lists it; else a working agent is drawn stopped
  const running = $derived(status === 'working' && active)
  const agents = $derived(agentsOf(view, now, running))
  const item = $derived<AgentItem | null>(agents.find((a) => a.key === selected && a.key !== 'main') ?? null)
  const hint = $derived(inputHint(status, view.step, chat, mode, item))
  const canType = $derived(hint.kind === 'send' || hint.kind === 'choose')
  const folded = $derived(promptRows(view.rows))
  const shown = $derived(
    view.rows
      .map((row, i) => ({ row, i }))
      .filter(({ row }) => (item ? 'parent' in row.event && row.event.parent === item.key : row.depth === 0)),
  )
  const pending = $derived(pendingSent(view, sent))
  // A saved step shows its own cost; a live run, what the runner has spent on it.
  const cost = $derived(opened ? opened.step.cost_usd : spent)
  const queued = $derived(chat?.queued ?? [])
  const subLabel = (agentId: string | null): string | undefined =>
    agentId === null ? undefined : (agents.find((a) => a.agentId === agentId)?.label ?? 'sub-agent')

  // What the last message did when it did not simply go in (a held one).
  let notice = $state<string | null>(null)
  // The steering banner and the controls of the session, from the step event.
  const banner = $derived(steeringText(view.step))
  const askShown = $derived(view.step?.held ?? false)
  let askOverride = $state<boolean | null>(null)
  let handing = $state(false)
  let controlError = $state<string | null>(null)
  // The server's word (a new step event) replaces what the checkbox was set to.
  $effect(() => {
    void view.step?.held
    askOverride = null
  })
  const handBackNow = async () => {
    handing = true
    controlError = null
    try {
      await handBack(id)
      onsent()
    } catch (e) {
      controlError = e instanceof Error ? e.message : String(e)
    } finally {
      handing = false
    }
  }
  const toggleAsk = async (on: boolean) => {
    askOverride = on
    controlError = null
    try {
      await setAskBefore(id, on)
    } catch (e) {
      askOverride = null
      controlError = e instanceof Error ? e.message : String(e)
    }
  }

  const send = async () => {
    const text = isBlank(composer.draft) ? '' : composer.draft.trim()
    const images = notesOf(composer.images)
    const to = canType ? item : null
    const reply = await submitDraft(
      () => composer,
      (c) => (composer = c),
      messageAgent,
      { mode, agent: to?.agentId },
    )
    if (!reply) return
    // A queued or held message shows from the runner's chat; the others show as sent until replayed.
    notice = messageNotice(reply)
    if (reply.status !== 'queued' && reply.status !== 'held' && composer.id === id) sent = [...sent, { text, images, at: Date.now(), to: to?.label, agent: to?.agentId, after: view.added }]
    // The runner's queue and the ticket's state changed: fetch them now.
    onsent()
  }
  function onSubmit(e: Event) {
    e.preventDefault()
    void send()
  }

  // Images join the composer by paste (a clipboard image), by a drop, or from the file button.
  const addFiles = async (files: Iterable<File>) => {
    const forId = composer.id
    const r = await addImages(composer.images, files)
    if (composer.id === forId) composer = { ...composer, images: r.images, error: r.error }
  }
  const imageFiles = (list: DataTransfer | null): File[] =>
    list ? [...list.files].filter((f) => f.type.startsWith('image/') || f.type === '') : []
  function onPaste(e: ClipboardEvent) {
    const files = imageFiles(e.clipboardData)
    if (files.length === 0) return
    e.preventDefault()
    void addFiles(files)
  }
  let dragging = $state(false)
  // A dropped file never makes the browser open it in place of the app; it is taken
  // only while the box can be typed in.
  function onDrop(e: DragEvent) {
    dragging = false
    if (!e.dataTransfer?.types.includes('Files')) return
    e.preventDefault()
    const files = imageFiles(e.dataTransfer)
    if (canType && files.length > 0) void addFiles(files)
  }
  function onDragOver(e: DragEvent) {
    if (!e.dataTransfer?.types.includes('Files')) return
    e.preventDefault()
    dragging = canType
  }
  function onPick(e: Event) {
    const input = e.currentTarget as HTMLInputElement
    const files = [...(input.files ?? [])]
    input.value = ''
    void addFiles(files)
  }
  const removeImage = (i: number) => (composer = { ...composer, images: composer.images.filter((_, j) => j !== i), error: null })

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
    // the stream starts over: a send point in the old rows means nothing now. `sent` is only
    // written here: reading it would make every send restart the stream.
    untrack(() => (sent = restartSends(sent)))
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
      view = emptyLive(true)
      next = null
    }
    opened = { run, step }
    try {
      const page = await readSavedStep(id, run, step.file, more ? view.lastSeq : 0)
      if (opened?.run !== run || opened.step !== step) return
      view = page.events.reduce((v, e) => applyEvent(v, e), view)
      next = page.next
    } catch (e) {
      error = e instanceof Error ? e.message : String(e)
    }
  }

  // A resumed session's `end` event carries the whole session's cost. A saved step shows
  // the step's own cost from run.json, as the history line does; the live view says which.
  function endCost(session: number | null): string {
    if (opened) return opened.step.cost_usd != null ? ` · ~$${opened.step.cost_usd.toFixed(2)}` : ''
    return session != null ? ` · session cost ~$${session.toFixed(2)}` : ''
  }

  const GLYPH = { working: '◐', done: '✓', failed: '✕', stopped: '·' } as const
  const tone = (a: AgentItem) => (a.state === 'working' ? 'go' : a.state === 'done' ? 'ok' : a.state === 'stopped' ? 'muted' : 'bad')
  const lineCount = (t: string) => t.split('\n').length
  const sub = (row: LiveRow) => {
    const e = row.event
    return e.kind === 'tool' ? view.subs.find((s) => s.id === e.id) : undefined
  }
  const calls = (toolId: string) => view.rows.filter((r) => r.event.kind === 'tool' && r.event.parent === toolId)
  const clock = (a: AgentItem) => (a.tookMs === null ? '' : took(a.tookMs))
  const mark = (a: AgentItem) => GLYPH[a.state]
</script>

{#snippet inl(parts: Inline[])}{#each parts as p, k (k)}{#if p.type === 'bold'}<b>{p.text}</b>{:else if p.type === 'code'}<code>{p.text}</code>{:else}{p.text}{/if}{/each}{/snippet}

{#snippet markdown(text: string)}
  {#each blocks(text) as b, k (k)}
    {#if b.type === 'heading'}
      <p class="md heading">{@render inl(b.inlines)}</p>
    {:else if b.type === 'bullet'}
      <p class="md" style:padding-left="{b.indent * 1.2}em">• {@render inl(b.inlines)}</p>
    {:else if b.type === 'numbered'}
      <p class="md">{b.number}. {@render inl(b.inlines)}</p>
    {:else if b.type === 'code'}
      <pre class="md code">{b.lines.join('\n')}</pre>
    {:else}
      <p class="md">{@render inl(b.inlines)}</p>
    {/if}
  {/each}
{/snippet}

{#snippet owner(text: string, to: string | undefined, at: string | null, state: string, images: ImageNote[] = [])}
  <div class="you">
    <span class="arrow">&gt;</span>
    <div>
      {#if text !== '' || images.length === 0}<span class="line">{to ? `to ${to}: ` : ''}{text}</span>{/if}
      {#each images as img, k (k)}<span class="line image-note">{imageLabel(img)}</span>{/each}
      <span class="muted">you{at ? ` · ${at}` : ''} · {state}</span>
    </div>
  </div>
{/snippet}

{#snippet toolRow(row: LiveRow, i: number)}
  {@const e = row.event}
  {#if e.kind === 'tool'}
    {@const s = sub(row)}
    {@const k = rowKey(row) ?? ''}
    {#if s}
      {@const a = agents.find((x) => x.key === s.id)}
      <div class="tool">
        <span class="line"
          ><span class:go={s.state === 'working'} class:ok={s.state !== 'working'}>{s.state === 'working' ? '◐' : '⏺'}</span>
          <b>{e.tool}</b>({s.label})
          <span class="muted"
            >· sub-agent · {s.state === 'working' ? 'running ' : `${s.toolCalls} tool ${s.toolCalls === 1 ? 'call' : 'calls'} · `}{a ? clock(a) : ''}</span
          ></span
        >
        {#if s.state === 'working'}
          <div class="nested">
            {#each calls(s.id) as c, j (j)}
              {#if c.event.kind === 'tool'}
                {@const last = j === calls(s.id).length - 1}
                <span class="line"
                  ><span class={last ? 'go' : 'ok'}>{last ? '◐' : '⏺'}</span> <b>{c.event.tool}</b> {c.event.summary}</span
                >
              {/if}
            {/each}
          </div>
        {:else if row.result}
          {@const all = row.result.head === '' ? [] : row.result.head.split('\n')}
          <span class="line" class:bad={!row.result.ok}
            ><span class="muted">⎿</span> {expanded[k] ? all.join('\n  ') : (all[0] ?? '')}</span
          >
          {#if all.length > 1}
            <button type="button" class="toggle" aria-expanded={!!expanded[k]} onclick={() => (expanded[k] = !expanded[k])}>
              {expanded[k] ? 'show less' : `+${all.length - 1} ${all.length - 1 === 1 ? 'line' : 'lines'}`}
            </button>
          {/if}
        {/if}
      </div>
    {:else}
      <div class="tool">
        <span class="line"><span class={row.result ? (row.result.ok ? 'ok' : 'bad') : ''}>⏺</span> <b>{e.tool}</b> {e.summary}</span>
        {#if e.diff && e.diff.lines.length > 0}
          <div class="diff">
            {#each e.diff.lines as l, j (j)}
              <span class="line" class:add={l.added} class:del={!l.added}>{l.added ? '+' : '-'} {l.text}</span>
            {/each}
            {#if e.diff.more > 0}<span class="muted">+{e.diff.more} more</span>{/if}
          </div>
        {/if}
        {#if e.todos && e.todos.length > 0}
          <div class="todos">
            {#each e.todos as t, j (j)}
              <span class="line" class:done={t.status === 'completed'}>{TODO_GLYPH[t.status] ?? '☐'} {t.text}</span>
            {/each}
          </div>
        {/if}
        {#if row.result}
          {@const r = row.result}
          {@const c = collapse(r.head, r.lines, !!expanded[k])}
          <div class="result" class:bad={!r.ok}>
            {#if c.shown.length === 0}
              <span class="line"><span class="muted">⎿</span> {r.ok ? 'result' : 'error'}</span>
            {/if}
            {#each c.shown as l, j (j)}
              <span class="line"><span class="muted">{j === 0 ? '⎿' : ' '}</span> {l}</span>
            {/each}
            {#if expanded[k] && c.more > 0}
              <span class="muted">… +{c.more} {c.more === 1 ? 'line' : 'lines'}</span>
            {/if}
            {#if c.more > 0 || expanded[k]}
              <button type="button" class="toggle" aria-expanded={!!expanded[k]} onclick={() => (expanded[k] = !expanded[k])}>
                {expanded[k] ? 'show less' : `… +${c.more} ${c.more === 1 ? 'line' : 'lines'}`}
              </button>
            {/if}
          </div>
        {/if}
      </div>
    {/if}
  {/if}
{/snippet}

{#snippet transcriptRow(row: LiveRow, i: number)}
  {@const e = row.event}
  {#if e.kind === 'step'}
    <div class="sep muted">── {e.name} · try {e.attempt} ──</div>
  {:else if e.kind === 'user'}
    {#if folded.has(i)}
      <div>
        <button type="button" class="toggle" aria-expanded={!!promptOpen[i]} onclick={() => (promptOpen[i] = !promptOpen[i])}>
          {promptOpen[i] ? '▾' : '▸'} step prompt ({lineCount(e.text)} {lineCount(e.text) === 1 ? 'line' : 'lines'})
        </button>
        {#if promptOpen[i]}<pre class="prompt muted">{e.text}</pre>{/if}
      </div>
    {:else}
      {@render owner(e.text, e.to?.name, hhmm(e.at), messageStatus(row, view.rows), e.images ?? [])}
    {/if}
  {:else if e.kind === 'text'}
    <div class="said"><span class="dot">⏺</span><div>{@render markdown(e.text)}</div></div>
  {:else if e.kind === 'tool'}
    {@render toolRow(row, i)}
  {:else if e.kind === 'tool_result'}
    <div class="result" class:bad={!e.ok}><span class="line"><span class="muted">⎿</span> {e.head}</span></div>
  {:else if e.kind === 'output'}
    <span class="line muted">{e.stream === 'stderr' ? 'stderr: ' : ''}{e.text}</span>
  {:else if e.kind === 'note'}
    <span class="line muted">· {e.text}</span>
  {:else if e.kind === 'end'}
    <span class="line" class:ok={e.outcome === 'success'} class:bad={e.outcome !== 'success'}>
      {e.outcome === 'success' ? '✓ step passed' : `✕ ${e.outcome}`}{e.turns != null ? ` · ${e.turns} ${e.turns === 1 ? 'turn' : 'turns'}` : ''}{e.duration_ms != null ? ` · ${took(e.duration_ms)}` : ''}{endCost(e.cost_usd)}
    </span>
  {/if}
{/snippet}

<Pane title="session">
<div class="in">
  {#if error}<p class="error" role="alert">{error}</p>{/if}
  {#if !following}
    {#if runs.length === 0 && !error}
      <p class="muted">No saved steps.</p>
    {:else}
      {#each runs as run (run.started)}
        <div class="saved">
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
  {/if}

  <div class="live">
    <header>
      <span class="who">{#if agents[0]}<span class={tone(agents[0])}>{mark(agents[0])}</span> {/if}{id}{#if title}{" "}<span class="title">{title}</span>{/if}</span>
      <span class="muted">{headerRight(view.step, agents[0]?.tookMs ?? null, cost ?? null)}</span>
    </header>
    {#if view.waiting}
      <p class="muted" role="status">{waitingText(view.waiting)}</p>
    {/if}
    {#if banner || view.step?.steering || view.step?.held}
      <p class="banner" role="status">
        {banner ?? ''}
        <button type="button" disabled={handing} onclick={handBackNow}>Hand back (/next)</button>
      </p>
    {/if}
    {#if view.step?.claude && following}
      <div class="ask"><Toggle checked={askOverride ?? askShown} label="ask before each step" onchange={toggleAsk} /></div>
    {/if}
    {#if controlError}<p class="error" role="alert">{controlError}</p>{/if}
    {#if stopped === 'not_running'}
      <p class="muted">The runner is not running, so there is nothing to follow.</p>
    {:else if stopped === 'not_found'}
      <p class="muted">This ticket was not found.</p>
    {:else if stopped === 'unauthorized'}
      <p class="muted">No access token.</p>
    {/if}
    {#if hasSession}
      <div class="tabs" role="tablist">
        <button type="button" role="tab" aria-selected={tab === 'claude'} onclick={() => (tab = 'claude')}>claude</button>
        <button type="button" role="tab" aria-selected={tab === 'steps'} onclick={() => (tab = 'steps')}>steps</button>
      </div>
    {/if}
    {#if hasSession && tab === 'claude'}
      <Terminal {id} active={active && tab === 'claude'} />
    {:else}
    <div class="body">
      <nav class="agents" aria-label="Agents">
        <span class="muted">agents</span>
        {#each agents as a (a.key)}
          <button type="button" class="agent" class:sub={a.key !== 'main'} aria-pressed={(item?.key ?? 'main') === a.key} onclick={() => (selected = a.key)}>
            <span><span class={tone(a)}>{mark(a)}</span> {a.label}</span>
            <span class="muted">{clock(a)}</span>
          </button>
        {/each}
        <span class="muted note">sub-agents run inside main; your messages go to main{item?.agentId ? ', which forwards them' : ''}</span>
      </nav>
      <div class="main">
        <div class="pick">
          <Picker
            bind:value={selected}
            items={agents.map((a) => ({ value: a.key, label: `${mark(a)} ${a.label}` }))}
            noun="agents"
            label="Agent"
            filter={false}
          />
        </div>
        <div class="rows">
          {#each shown as { row, i } (i)}
            {@render transcriptRow(row, i)}
          {/each}
          {#if !item}
            {#each pending as m, j (j)}
              {@render owner(m.text, m.to, hhmm(m.at), messageStatus({ event: { kind: 'user', seq: 0, text: m.text }, depth: 0 }, [], true), m.images ?? [])}
            {/each}
            {#each queued as q, j (j)}
              {@render owner(q.text, subLabel(q.target), hhmm(q.queued_at), messageStatus({ event: { kind: 'user', seq: 0, text: q.text }, depth: 0 }, [], false, true), q.images ?? [])}
            {/each}
          {/if}
        </div>
      </div>
    </div>
    <form onsubmit={onSubmit} class:dragging ondragover={onDragOver} ondragleave={() => (dragging = false)} ondrop={onDrop}>
      {#if hint.kind === 'choose'}
        <fieldset class="mode">
          <legend class="muted">A message to a ticket nobody is working on</legend>
          <Cycle values={['follow_up', 'quick']} value={mode} label="Message mode" segmented labels={{ follow_up: 'follow-up run', quick: 'type to the session' }} onchange={(v) => (mode = v as Mode)} />
        </fieldset>
      {/if}
      <textarea
        rows="2"
        maxlength="4000"
        aria-label="Message to the agent"
        placeholder={hint.text}
        disabled={!canType}
        bind:value={composer.draft}
        onkeydown={onKey}
        onpaste={onPaste}
      ></textarea>
      {#if composer.images.length > 0}
        <ul class="thumbs" aria-label="Images to send">
          {#each composer.images as img, i (i)}
            <li>
              <img src={dataUrl(img)} alt={img.name} />
              <span class="muted">{imageLabel(img)}</span>
              <button type="button" class="remove" aria-label="Remove {img.name}" onclick={() => removeImage(i)}>×</button>
            </li>
          {/each}
        </ul>
      {/if}
      {#if hint.kind === 'refused' || hint.kind === 'answer'}<p class="muted">{hint.text.replace(/^> /, '')}</p>{/if}
      <label class="pick btn" class:off={!canType}>
        <input type="file" accept="image/png,image/jpeg,image/gif,image/webp" multiple disabled={!canType} onchange={onPick} />
        Add image
      </label>
      <button type="submit" class="btn go" disabled={!canType || composer.sending || (isBlank(composer.draft) && composer.images.length === 0)}>Send</button>
      {#if composer.error}<p class="error" role="alert">{composer.error}</p>{/if}
      {#if notice}<p class="muted" role="status">{notice}</p>{/if}
    </form>
    {/if}
  </div>
</div>
</Pane>

<style>
  .in {
    display: flex;
    flex-direction: column;
    gap: 0.6rem;
    padding: 14px 12px 10px;
  }
  p {
    margin: 0;
  }
  .banner {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 0.5rem;
    margin: 0;
    font-weight: 600;
  }
  .tabs {
    display: flex;
    gap: 0.3rem;
  }
  .tabs button[aria-selected='true'] {
    border-color: var(--you);
    color: var(--you);
  }
  .ask {
    display: flex;
    align-items: center;
    gap: 0.4rem;
    font-size: 0.85rem;
  }
  .muted {
    font-size: 0.78rem;
    color: var(--faint);
  }
  .error {
    font-size: 0.85rem;
    color: var(--fail);
  }
  .go {
    color: var(--you);
  }
  .ok {
    color: var(--done);
  }
  .bad {
    color: var(--fail);
  }
  .live {
    container-type: inline-size;
    display: flex;
    flex-direction: column;
    gap: 0.4rem;
    font-family: ui-monospace, monospace;
    font-size: 0.78rem;
  }
  header {
    display: flex;
    justify-content: space-between;
    gap: 0.6rem;
    border-bottom: 1px solid var(--frame);
    padding-bottom: 0.3rem;
  }
  .who {
    font-weight: 700;
    min-width: 0;
    overflow-wrap: anywhere;
  }
  .title {
    font-weight: 400;
  }
  .body {
    display: flex;
    gap: 0.6rem;
    min-height: 0;
  }
  .agents {
    width: 12rem;
    flex: none;
    display: flex;
    flex-direction: column;
    gap: 0.1rem;
    border-right: 1px solid var(--frame);
    padding-right: 0.5rem;
  }
  .agent {
    display: flex;
    justify-content: space-between;
    gap: 0.4rem;
    border: 0;
    background: none;
    padding: 0.1rem 0.3rem;
    font: inherit;
    color: inherit;
    text-align: left;
    cursor: pointer;
    border-radius: 3px;
  }
  .agent.sub {
    padding-left: 1.1rem;
  }
  .agent[aria-pressed='true'] {
    background: var(--sel);
  }
  .note {
    margin-top: 0.4rem;
  }
  .main {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 0.3rem;
  }
  .pick {
    display: none;
    font: inherit;
    align-self: flex-start;
  }
  /* Under 60 characters the agents column makes way; a menu picks the agent instead. */
  @container (max-width: 60ch) {
    .agents {
      display: none;
    }
    .pick {
      display: block;
    }
  }
  .rows {
    display: flex;
    flex-direction: column;
    gap: 0.45rem;
    max-height: 24rem;
    overflow-y: auto;
  }
  .sep {
    text-align: center;
  }
  .said {
    display: flex;
    gap: 0.4rem;
  }
  .md {
    margin: 0;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  .md.heading {
    font-weight: 700;
  }
  .code {
    background: var(--sel);
    padding: 0.2rem 0.4rem;
    border-radius: 3px;
    font: inherit;
    overflow-x: auto;
  }
  code {
    color: var(--you);
    font: inherit;
  }
  .you {
    display: flex;
    gap: 0.4rem;
    background: var(--sel);
    border-radius: 4px;
    padding: 0.3rem 0.5rem;
  }
  .you > div {
    display: flex;
    flex-direction: column;
    min-width: 0;
  }
  .arrow {
    color: var(--you);
    font-weight: 700;
  }
  .prompt {
    margin: 0.2rem 0 0;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    font-family: inherit;
  }
  .tool {
    display: flex;
    flex-direction: column;
    gap: 0.15rem;
  }
  .nested {
    display: flex;
    flex-direction: column;
    border-left: 1px solid var(--frame);
    margin-left: 0.3rem;
    padding-left: 0.6rem;
  }
  .line {
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  .result {
    display: flex;
    flex-direction: column;
    color: var(--faint);
    padding-left: 1rem;
  }
  .diff,
  .todos {
    display: flex;
    flex-direction: column;
    padding-left: 1rem;
  }
  .add {
    color: var(--done);
  }
  .del {
    color: var(--fail);
  }
  .done {
    color: var(--faint);
    text-decoration: line-through;
  }
  .toggle {
    align-self: flex-start;
    border: 0;
    background: none;
    padding: 0;
    font: inherit;
    color: var(--you);
    cursor: pointer;
  }
  .step[aria-pressed='true'] {
    font-weight: 600;
  }
  .saved {
    display: flex;
    flex-direction: column;
    gap: 0.3rem;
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
    font-family: var(--sans);
    color: var(--bright);
    background: none;
    border: 1px solid var(--frame);
    border-radius: 3px;
    padding: 6px 8px;
    resize: vertical;
  }
  textarea:disabled {
    background: none;
    color: var(--faint);
    cursor: not-allowed;
  }
  textarea::placeholder {
    color: var(--faint);
  }
  form.dragging textarea {
    outline: 2px dashed currentColor;
  }
  .thumbs {
    display: flex;
    flex-wrap: wrap;
    gap: 0.5rem;
    list-style: none;
    margin: 0;
    padding: 0;
  }
  .thumbs li {
    position: relative;
    display: flex;
    flex-direction: column;
    max-width: 9rem;
    font-size: 0.8em;
  }
  .thumbs img {
    max-width: 9rem;
    max-height: 6rem;
    object-fit: contain;
    border-radius: 4px;
  }
  .thumbs .remove {
    position: absolute;
    top: 0;
    right: 0;
    padding: 0 0.35rem;
    line-height: 1.2;
  }
  .pick input {
    position: absolute;
    width: 1px;
    height: 1px;
    opacity: 0;
  }
  .pick {
    position: relative;
    cursor: pointer;
  }
  .pick.off {
    opacity: 0.5;
    cursor: default;
  }
  .mode {
    display: flex;
    gap: 0.8rem;
    border: 0;
    padding: 0;
    margin: 0;
  }
  .mode legend {
    float: left;
    margin-right: 0.8rem;
    padding: 0;
  }
</style>
