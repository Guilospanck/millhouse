<script lang="ts">
  import Cycle from './Cycle.svelte'
  const PRIORITIES = ['urgent', 'high', 'normal', 'low'] as const
  import { untrack } from 'svelte'
  import Live from './Live.svelte'
  import { cleanLines } from './rich'
  import Rich from './Rich.svelte'
  import Ask from './Ask.svelte'
  import Plan from './Plan.svelte'
  import Pane from './Pane.svelte'
  import { hhmm } from './live'
  import { latestWins } from './latest'
  import TokenBox from './TokenBox.svelte'
  import { GITHUB_TOKEN_KIND, blockedText } from './token-box'
  import { IMAGE_KIND } from './image-box'
  import {
    addComment,
    deleteAttachment,
    fetchAttachment,
    getPlan,
    patchTicket,
    queue,
    setStatus,
    unqueue,
    uploadAttachment,
  } from './api'
  import {
    confirmDiscard,
    flagLabel,
    formFromTicket,
    formPatch,
    mergeForm,
    nextStatusChoice,
    pastedName,
    safePrUrl,
    STATUS_LABELS,
    STATUSES,
    uploadWithRetry,
  } from './board'
  import type { FormFields } from './board'
  import { unknownProject } from './projects'
  import Picker from './Picker.svelte'
  import { projectItems } from './picker'
  import type { PickItem } from './picker'
  import { readRecentProject } from './settings'
  import type { Attachment, ProjectEntry, Chat, Priority, RunnerStep, Status, Ticket, TicketPlan } from './types'

  let {
    ticket,
    problems,
    projects = [],
    onnewproject,
    onclose,
    onchange,
    onmoved = () => {},
    dirty = $bindable(false),
    escapeEnabled = true,
    keysOn = true,
    editFocus = $bindable(false),
    chat = null,
    active = false,
    spent = null,
    entry = null,
    onsent = () => {},
    onimage,
    focused = false,
  }: {
    /** The details part is the selected part: its frame lights up like the other panes'. */
    focused?: boolean
    ticket: Ticket
    problems: string[]
    /** The registered projects; the ticket runs in its project's context. */
    projects?: ProjectEntry[]
    /** The `+ new project` row of the picker: open the new-project form with this name. */
    onnewproject?: (name: string) => void
    onclose: () => void
    onchange: () => void | Promise<void>
    /** A save moved the ticket to another project: its new full name. */
    onmoved?: (id: string) => void
    /** Unsaved edits in the form; the parent asks before switching tickets. */
    dirty?: boolean
    /** False while a layer on top (the new-ticket form) owns Escape. */
    escapeEnabled?: boolean
    /** False while a session or an overlay has the keys: the ask box's number keys wait. */
    keysOn?: boolean
    /** Set by the `e` key: the title field takes the focus, then this resets. */
    editFocus?: boolean
    /** The runner's chat for this ticket (queued messages, kept session). */
    chat?: Chat | null
    /** The runner has an entry for this ticket. */
    active?: boolean
    /** What the current run has cost (the runner's `spent_usd`). */
    spent?: number | null
    /** The runner's entry for this ticket (current step, attempt). */
    entry?: RunnerStep | null
    /** A message went in, was queued or started a run: refresh the runner status. */
    onsent?: () => void
    /** Open the image box of the ticket's project (a ticket waiting for a new image). */
    onimage?: (project: string) => void
  } = $props()

  // Formats a browser renders safely in an <img>. SVG is deliberately absent.
  const PREVIEWABLE = new Set([
    'image/png',
    'image/jpeg',
    'image/gif',
    'image/webp',
    'image/avif',
    'image/bmp',
  ])

  // Latest server copy: starts from the prop, replaced by each action's response.
  let current = $state<Ticket>(untrack(() => ticket))
  // Fields start from the same value as `baseline`, so the first run of the reload effect
  // below sees no edits and does not treat blank fields as the user's changes.
  const initial = untrack(() => formFromTicket(ticket))
  let title = $state(initial.title)
  let project = $state(initial.project)
  let tags = $state(initial.tags)
  let priority = $state<Priority>(initial.priority)
  let description = $state(initial.description)
  let statusChoice = $state<Status>(untrack(() => ticket.status))
  let note = $state('')
  let comment = $state('')
  let busy = $state(false)
  let uploading = $state(false)
  let dragging = $state(false)
  let error = $state<string | null>(null)
  let previews = $state<Record<string, string>>({})
  // The form fields as last filled from a server copy; only fields that differ from it
  // are saved, so a save never reverts what someone else changed meanwhile.
  let baseline = $state<FormFields>(initial)

  function setForm(f: FormFields) {
    title = f.title
    project = f.project
    tags = f.tags
    priority = f.priority
    description = f.description
  }

  function fromTicket(t: Ticket) {
    // Use a local copy: reading `baseline` back here would make the reload effect depend on
    // the state it just wrote and re-trigger itself (effect_update_depth_exceeded).
    const f = formFromTicket(t)
    baseline = f
    setForm(f)
  }

  /** A newer copy while editing: refresh the fields the user has not touched. */
  function mergeTicket(t: Ticket) {
    const m = mergeForm(form, baseline, t)
    baseline = m.baseline
    setForm(m.form)
  }

  const form = $derived<FormFields>({ title, project, tags, priority, description })
  const patch = $derived(formPatch(form, baseline))
  const hasEdits = $derived(Object.keys(patch).length > 0)
  // Only a changed project is checked: a flagged ticket can still be saved otherwise.
  const projectError = $derived(patch.project === undefined ? null : unknownProject(project, projects.map((p) => p.name)))
  $effect(() => {
    dirty = hasEdits
    return () => (dirty = false)
  })

  // The list reloaded or another ticket was opened: take the new copy, but keep unsaved edits.
  let shownId = untrack(() => ticket.id)
  let shownStatus = untrack(() => ticket.status)
  $effect(() => {
    const t = ticket
    const wasDirty = untrack(() => hasEdits)
    // A status picked but not yet set survives a reload that did not change the ticket's status.
    const choice = untrack(() => statusChoice)
    statusChoice = nextStatusChoice({ id: shownId, status: shownStatus }, t, choice)
    shownStatus = t.status
    current = t
    if (t.id !== shownId || !wasDirty) {
      fromTicket(t)
      if (t.id !== shownId) {
        note = ''
        comment = ''
        error = null
      }
    } else {
      untrack(() => mergeTicket(t))
    }
    shownId = t.id
  })

  // `resync` replaces the form with the server copy (only after a save). Other actions keep
  // unsaved edits in the form.
  async function run(action: () => Promise<Ticket | void>, resync = false) {
    if (busy) return
    const hadEdits = hasEdits
    busy = true
    error = null
    try {
      const t = await action()
      const movedTo = t && t.id !== current.id ? t.id : null
      if (t) {
        current = t
        if (resync || !hadEdits) {
          fromTicket(t)
          statusChoice = t.status
        } else {
          mergeTicket(t)
          statusChoice = t.status
        }
      }
      if (movedTo) {
        // Reload first: selecting a name the list does not have yet would close the drawer.
        await onchange()
        onmoved(movedTo)
      } else void onchange()
    } catch (e) {
      error = e instanceof Error ? e.message : String(e)
    } finally {
      busy = false
    }
  }

  const save = () => run(() => patchTicket(current.id, patch), true)

  const changeStatus = () =>
    run(async () => {
      const t = await setStatus(
        current.id,
        statusChoice,
        statusChoice === 'blocked' && note.trim() ? note.trim() : undefined,
      )
      note = ''
      return t
    })

  const toggleQueue = () =>
    run(() => (current.status === 'queued' ? unqueue(current.id) : queue(current.id)))

  const sendComment = () =>
    run(async () => {
      const t = await addComment(current.id, comment)
      comment = ''
      return t
    })

  // `pasted`: files from the clipboard, renamed so screenshots do not all share a name.
  async function upload(files: Iterable<File>, pasted = false) {
    const list = [...files]
    if (list.length === 0 || uploading) return
    // The whole batch goes to the ticket shown when it started, even if another opens.
    const id = current.id
    uploading = true
    error = null
    try {
      for (const f of list) {
        const name = pasted ? pastedName(f.type, new Date()) : f.name
        await uploadWithRetry((n) => uploadAttachment(id, f, n), name)
      }
      onchange()
    } catch (e) {
      error = e instanceof Error ? e.message : String(e)
    } finally {
      uploading = false
    }
  }

  const removeAttachment = (a: Attachment) => run(() => deleteAttachment(current.id, a.name))

  function onpaste(e: ClipboardEvent) {
    const files = e.clipboardData?.files
    if (files && files.length > 0) {
      e.preventDefault()
      void upload(files, true)
    }
  }

  const hasFiles = (e: DragEvent) => !!e.dataTransfer?.types.includes('Files')

  function ondrop(e: DragEvent) {
    if (!hasFiles(e)) return
    e.preventDefault()
    dragging = false
    if (e.dataTransfer?.files) void upload(e.dataTransfer.files)
  }

  function onpick(e: Event & { currentTarget: HTMLInputElement }) {
    const input = e.currentTarget
    void upload(input.files ?? [])
    input.value = ''
  }

  // Image previews: fetch with the token, show through blob: URLs, revoke on cleanup.
  const previewId = $derived(current.id)
  const previewKey = $derived(
    current.attachments
      .filter((a) => PREVIEWABLE.has(a.media_type))
      .map((a) => `${a.name}\n${a.media_type}\n${a.size}\n${a.added_at}`)
      .join('\n\n'),
  )
  $effect(() => {
    void previewKey
    const id = previewId
    const wanted = untrack(() => current.attachments).filter((a) => PREVIEWABLE.has(a.media_type))
    const created: string[] = []
    let cancelled = false
    previews = {}
    for (const a of wanted) {
      fetchAttachment(id, a.name)
        .then((blob) => {
          if (cancelled) return
          const url = URL.createObjectURL(new Blob([blob], { type: a.media_type }))
          created.push(url)
          previews[a.name] = url
        })
        .catch(() => {
          // no preview; the download link still works
        })
    }
    return () => {
      cancelled = true
      for (const u of created) URL.revokeObjectURL(u)
    }
  })

  async function download(a: Attachment) {
    error = null
    try {
      const blob = await fetchAttachment(current.id, a.name)
      const url = URL.createObjectURL(blob)
      const link = document.createElement('a')
      link.href = url
      link.download = a.name
      link.click()
      setTimeout(() => URL.revokeObjectURL(url), 10_000)
    } catch (e) {
      error = e instanceof Error ? e.message : String(e)
    }
  }

  function requestClose() {
    if (confirmDiscard(hasEdits)) onclose()
  }

  let titleInput = $state<HTMLInputElement | null>(null)
  $effect(() => {
    if (editFocus && titleInput) {
      titleInput.focus()
      editFocus = false
    }
  })

  // The plan: fetched when a ticket opens and on each reload; a failed fetch keeps the last plan of the same ticket.
  let plan = $state<TicketPlan | null>(null)
  let planId = ''
  const loadPlan = latestWins(
    () => getPlan(planId),
    (p) => (plan = p),
    () => {}, // keep the last good plan; a ticket switch clears it below
  )
  let planFor = ''
  $effect(() => {
    void ticket // each list reload hands a new copy: ask for the plan again
    const id = current.id
    if (id !== planFor) {
      plan = null
      planFor = id
    }
    planId = id
    void loadPlan()
  })

  const isQueued = $derived(current.status === 'queued')
  // Only the runner sets `needs_you`: offer it only as the status the ticket has now.
  const statusOptions = $derived(
    STATUSES.filter((s) => s !== 'needs_you' || s === current.status),
  )
  const STATUS_DOT: Record<Status, string> = {
    backlog: 'var(--faint)',
    queued: 'var(--text)',
    working: 'var(--work)',
    needs_you: 'var(--needs)',
    in_review: 'var(--review)',
    blocked: 'var(--fail)',
    done: 'var(--done)',
  }
  const statusItems = $derived<PickItem[]>(
    statusOptions.map((s) => ({ value: s, label: STATUS_LABELS[s].toLowerCase(), dot: STATUS_DOT[s] })),
  )
  const flagged = $derived(problems.length > 0)
  const queueBlocked = $derived(flagged && !isQueued)
  const fullAt = (s: string) => s.replace('T', ' ').replace(/\.\d+/, '').replace('Z', ' UTC')
</script>

<svelte:window onkeydown={(e) => e.key === 'Escape' && !e.defaultPrevented && escapeEnabled && requestClose()} />

<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
<aside
  class="drawer"
  class:on={focused}
  class:dragging
  aria-label="Ticket {current.id}"
  {onpaste}
  ondragover={(e) => {
    if (!hasFiles(e)) return
    e.preventDefault()
    dragging = true
  }}
  ondragleave={() => (dragging = false)}
  {ondrop}
>
  <header>
    <span class="id">{current.id}</span>
    <span class="state" style:color={STATUS_DOT[current.status]}>● {STATUS_LABELS[current.status].toLowerCase()}</span>
    <span class="grow"></span>
    <button type="button" class="btn" onclick={requestClose} aria-label="close details">close <span class="f">esc</span></button>
  </header>
  <div class="title sans">{current.title || '(untitled)'}</div>

  {#key current.id}
    <Ask ticket={current} {keysOn} />
  {/key}

  {#if flagged}
    <p class="warn" role="status">Cannot be queued ({flagLabel(problems)}): {problems.join(', ')}</p>
  {/if}
  {#if error}<p class="error" role="alert">{error}</p>{/if}

  {#if current.status === 'blocked' && current.blocked_kind === GITHUB_TOKEN_KIND && current.project}
    {#key `${current.id}/${current.project}`}
      <TokenBox project={current.project} reason={blockedText(current.history)} ondone={onchange} />
    {/key}
  {/if}

  {#if current.status === 'blocked' && current.blocked_kind === IMAGE_KIND && current.project}
    {@const project = current.project}
    <p class="warn" role="status">
      needs a new image: the image box opens by itself; or T on the project, then b
      {#if onimage}<button type="button" class="btn" onclick={() => onimage(project)}>image box</button>{/if}
    </p>
  {/if}

  <Pane title="ticket">
    <div class="in grid">
      <label for="t-title">title</label>
      <input id="t-title" class="sans" bind:value={title} bind:this={titleInput} />
      <span class="lab">project</span>
      <div>
        <Picker
          bind:value={project}
          items={projectItems(projects, readRecentProject(typeof localStorage === 'undefined' ? null : localStorage))}
          noun="projects"
          label="Project"
          newLabel="new project"
          onnew={onnewproject}
        />
        {#if projectError}<p class="error" role="alert">{projectError}</p>{/if}
      </div>
      <span class="lab">priority</span>
      <div><Cycle values={PRIORITIES} value={priority} label="Priority" segmented onchange={(v) => (priority = v as Priority)} /></div>
      <span class="lab">status</span>
      <div class="stack">
        <div class="row">
          <div class="statuspick">
            <Picker bind:value={statusChoice} items={statusItems} noun="statuses" label="Status" filter={false} />
          </div>
          <button type="button" class="btn" disabled={busy || statusChoice === current.status} onclick={changeStatus}>set status</button>
        </div>
        {#if statusChoice === 'blocked'}
          <input bind:value={note} placeholder="Why is it blocked?" aria-label="Blocked note" />
        {/if}
      </div>
      <label for="t-tags">tags</label>
      <input id="t-tags" bind:value={tags} placeholder="comma separated" />
      <span class="lab">queue</span>
      <div class="row">
        <button
          type="button"
          class="btn"
          disabled={busy || queueBlocked}
          title={queueBlocked ? problems.join(', ') : ''}
          onclick={toggleQueue}
        >
          {isQueued ? 'unqueue' : 'queue'}
        </button>
        {#if queueBlocked}<span class="warn">Cannot queue: {problems.join(', ')}</span>{/if}
      </div>
    </div>
  </Pane>

  <Pane title="description">
    <div class="in stack">
      <textarea class="sans" rows="6" aria-label="Description" bind:value={description}></textarea>
      <div class="row">
        <button type="button" class="btn primary" disabled={!hasEdits || busy || projectError !== null} onclick={save}>save</button>
        <button type="button" class="btn" disabled={!hasEdits || busy} onclick={() => { fromTicket(current); statusChoice = current.status }}>revert</button>
      </div>
    </div>
  </Pane>

  <Plan {plan} {entry} status={current.status} />

  <Pane title="attachments">
    <div class="in stack">
      {#if current.attachments.length > 0}
        <ul class="attachments">
          {#each current.attachments as a (a.name)}
            <li>
              {#if previews[a.name]}
                <img src={previews[a.name]} alt={a.name} />
              {/if}
              <div class="att-row">
                <button type="button" class="link" onclick={() => download(a)}>{a.name}</button>
                <span class="muted">{a.media_type}, {a.size} bytes</span>
                <button type="button" class="btn" disabled={busy} onclick={() => removeAttachment(a)}>delete</button>
              </div>
            </li>
          {/each}
        </ul>
      {/if}
      <label class="btn picker" class:off={uploading}>
        add files, or drop or paste them here
        <input type="file" multiple onchange={onpick} disabled={uploading} />
      </label>
      {#if uploading}<p class="muted" role="status">Uploading...</p>{/if}
    </div>
  </Pane>

  <Pane title="comment">
    <div class="in stack">
      <textarea class="sans" rows="3" bind:value={comment} aria-label="Comment"></textarea>
      <div class="row">
        <button type="button" class="btn" disabled={busy || comment.trim() === ''} onclick={sendComment}>add comment</button>
      </div>
    </div>
  </Pane>

  {#if safePrUrl(current.pr_url)}
    <Pane title="pull request">
      <div class="in">
        <a href={safePrUrl(current.pr_url)} target="_blank" rel="noopener noreferrer">{current.pr_url}</a>
      </div>
    </Pane>
  {/if}

  <Live id={current.id} title={current.title} {spent} status={current.status} {chat} {active} {onsent} />

  <Pane title="history">
    <ol class="in history">
      {#each [...current.history].reverse() as h, i (current.history.length - i)}
        <li title={`${fullAt(h.at)} ${h.actor}: ${h.text}`}>
          <span class="f">{hhmm(h.at) ?? ''}</span>
          <span class="bright">{h.actor}</span>
          <span class="f text"><Rich text={cleanLines(h.text)} /></span>
        </li>
      {/each}
    </ol>
  </Pane>
</aside>

<style>
  .drawer {
    box-sizing: border-box;
    min-width: 0;
    min-height: 0;
    overflow-y: auto;
    padding: 16px 14px;
    display: flex;
    flex-direction: column;
    gap: 18px;
    background: var(--bg);
    border: 1px solid var(--frame);
    border-radius: 6px;
  }
  .drawer > :global(*) {
    flex-shrink: 0;
  }
  .drawer.on {
    border-color: var(--focus);
  }
  .drawer.dragging {
    outline: 2px dashed var(--you);
    outline-offset: -6px;
  }
  header {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .id {
    color: var(--bright);
    font-weight: 700;
    white-space: nowrap;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  header :global(.state) {
    white-space: nowrap;
    flex-shrink: 0;
  }
  .grow {
    flex: 1;
  }
  .title {
    margin-top: -8px;
    font-size: 16px;
    font-weight: 600;
    color: var(--bright);
    overflow-wrap: anywhere;
  }
  .f {
    color: var(--faint);
  }
  .in {
    padding: 14px 12px 10px;
    min-width: 0;
  }
  .grid {
    display: grid;
    grid-template-columns: 74px minmax(0, 1fr);
    gap: 8px 10px;
    align-items: start;
  }
  .grid label,
  .grid .lab {
    color: var(--faint);
    padding: 5px 0 0;
  }
  .stack {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .statuspick {
    min-width: 10rem;
  }
  input,
  textarea {
    font: inherit;
    color: var(--bright);
    background: none;
    border: 1px solid var(--frame);
    border-radius: 6px;
    padding: 4px 8px;
    min-width: 0;
    box-sizing: border-box;
  }
  input.sans,
  textarea.sans {
    font-family: var(--sans);
  }
  textarea {
    width: 100%;
    font-size: 14px;
    line-height: 1.55;
    resize: vertical;
  }
  input[type='file'] {
    position: absolute;
    width: 1px;
    height: 1px;
    opacity: 0;
    overflow: hidden;
  }
  .picker {
    position: relative;
    align-self: flex-start;
  }
  .picker:focus-within {
    outline: 1px solid var(--focus);
    outline-offset: 1px;
  }
  .picker.off {
    opacity: 0.5;
  }
  .row {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
  }
  .btn {
    display: inline-flex;
    gap: 8px;
    align-items: center;
    padding: 2px 8px;
    border: 1px solid var(--frame);
    border-radius: 6px;
    color: var(--bright);
    cursor: pointer;
  }
  .btn:hover:not(:disabled) {
    border-color: var(--focus);
  }
  .btn.primary {
    border-color: var(--work);
    color: var(--work);
  }
  button.link {
    color: var(--you);
    text-decoration: underline;
    overflow-wrap: anywhere;
    text-align: left;
  }
  a {
    color: var(--review);
    overflow-wrap: anywhere;
  }
  button:disabled {
    opacity: 0.5;
    cursor: not-allowed;
  }
  .error {
    margin: 0;
    color: var(--fail);
    overflow-wrap: anywhere;
  }
  .warn {
    margin: 0;
    color: var(--needs);
  }
  .muted {
    font-size: 12px;
    color: var(--faint);
  }
  ul,
  ol {
    margin: 0;
    padding: 0;
    list-style: none;
  }
  .attachments li {
    display: flex;
    flex-direction: column;
    gap: 4px;
    margin-bottom: 6px;
  }
  .attachments img {
    max-width: 100%;
    max-height: 14rem;
    object-fit: contain;
    align-self: flex-start;
    border: 1px solid var(--frame);
    border-radius: 6px;
  }
  .att-row {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
  }
  /* every line of an entry shows, wrapped, as in the terminal app (a runtime hint is several lines) */
  .history li {
    display: flex;
    gap: 10px;
  }
  .history li > .f:first-child,
  .history .bright {
    flex: none;
    white-space: nowrap;
  }
  .history .bright {
    color: var(--bright);
  }
  .history .text {
    flex: 1;
    min-width: 0;
  }
</style>
