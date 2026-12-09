<script lang="ts">
  import { onDestroy, onMount, tick } from 'svelte'
  import { ApiError, getCostToday, getRunnerStatus, getUsage, handBack, listProjects, listTickets, queue, setAskBefore, setStatus, unqueue } from './lib/api'
  import { askBeforeText, handBackText, NO_PR, NO_TICKET_IN_LIVE, prOpening, runMove } from './lib/actions'
  import { agentRows, keptSession, nextTab, selectAgent } from './lib/agents'
  import { NO_AGENT, NOT_CONNECTED, NOT_CONNECTED_YET } from './lib/paste'
  import { filterAfterSelect, firstCard, focusPart, keyedTicket, stepCard, stepLane, stepProject, stepProjectRow } from './lib/board-nav'
  import type { Part } from './lib/board-nav'
  import { isMac, isTextTarget, keyAction } from './lib/keymap'
  import type { WebAction } from './lib/keymap'
  import { queueCheck, stepTarget, unqueueCheck } from './lib/moves'
  import { nextNeedsYou, NOTHING_NEEDS_YOU } from './lib/needs-you'
  import { clean, NO_TICKET } from './lib/project-actions'
  import { readSingleKeys, writeSingleKeys } from './lib/settings'
  import { filterBySearch } from './lib/jump'
  import type { JumpAct, JumpItem } from './lib/jump'
  import { tokenForTicket, tokenNeededOnProject } from './lib/token-box'
  import { announce, FLASH_LIFE, ToastQueue, tokenWarnings, unownedChanges } from './lib/toasts'
  import type { Toast } from './lib/toasts'
  import { touched } from './lib/own'
  import Toasts from './lib/Toasts.svelte'
  import type { RemoveBox } from './lib/project-actions'
  import { subscribe } from './lib/events'
  import { followMove } from './lib/ids'
  import Board from './lib/Board.svelte'
  import Agents from './lib/Agents.svelte'
  import { confirmDiscard, groupByStatus, safePrUrl } from './lib/board'
  import { latestWins } from './lib/latest'
  import { filterByProject } from './lib/projects'
  import JumpBox from './lib/JumpBox.svelte'
  import KeysOverlay from './lib/KeysOverlay.svelte'
  import NewProject from './lib/NewProject.svelte'
  import NewTicket from './lib/NewTicket.svelte'
  import ProjectList from './lib/ProjectList.svelte'
  import Usage from './lib/Usage.svelte'
  import TicketDrawer from './lib/TicketDrawer.svelte'
  import type { EventsStatus } from './lib/events'
  import type { CostToday, ProjectEntry, RunnerStatus, Status, Ticket, TicketEntry, UsageReading } from './lib/types'

  let entries = $state<TicketEntry[]>([])
  let runner = $state<RunnerStatus | null>(null)
  let error = $state<string | null>(null)
  let stream = $state<EventsStatus>('connected')
  let selectedId = $state<string | null>(null)
  let projects = $state<ProjectEntry[]>([])
  let usage = $state<Partial<UsageReading> | null>(null)
  let cost = $state<CostToday | null>(null)
  let now = $state(Date.now())
  let projectFilter = $state<string | null>(null)
  let creating = $state(false)
  let creatingProject = $state(false)
  let drawerDirty = $state(false)

  /** A box on top of the page; the keys other than Escape wait while one is open. */
  type Overlay =
    | { kind: 'keys' }
    | { kind: 'jump' }
    | { kind: 'remove'; box: RemoveBox }
    | { kind: 'playbook'; project: string }
    | { kind: 'token'; project: string }

  let focus = $state<Part>('board')
  let cursorId = $state<string | null>(null)
  let overlay = $state<Overlay | null>(null)
  let singleKeys = $state(readSingleKeys(storage()))
  let agentSel = $state<string | null>(null)
  let inSession = $state(false)
  let editFocus = $state(false)
  let search = $state('')
  let searchEl = $state<HTMLInputElement>()
  let flashText = $state<string | null>(null)
  let agentsView = $state<{ focusList: () => void }>()
  let flashTimer: ReturnType<typeof setTimeout> | undefined

  function storage(): Storage | null {
    try {
      return localStorage
    } catch {
      return null
    }
  }

  onDestroy(() => clearTimeout(flashTimer))

  const toastQueue = new ToastQueue()
  const warned = new Set<string>()
  let shownToasts = $state<Toast[]>([])
  let permission = $state<NotificationPermission | 'unsupported'>(
    typeof Notification === 'undefined' ? 'unsupported' : Notification.permission,
  )

  function refreshToasts() {
    const next = toastQueue.shown(Date.now())
    if (next.length !== shownToasts.length || next.some((t, i) => t !== shownToasts[i])) shownToasts = next
  }

  /** Opens what a toast points at: the ticket's drawer (cursor and filter follow) or the project filter. */
  function pickToast(t: Toast) {
    if ('ticket' in t.target) {
      const id = t.target.ticket
      const tk = ticketById(id)
      if (!tk || !select(id)) return
      cursorId = id
      projectFilter = filterAfterSelect(projectFilter, tk.project)
      focus = 'board'
    } else {
      projectFilter = t.target.project
    }
  }

  /** Queues toasts and posts them as system notifications when the page is not in front. */
  export function pushToast(t: Toast) {
    pushToasts([t])
  }

  function pushToasts(list: Toast[]) {
    if (list.length === 0) return
    const now = Date.now()
    for (const t of list) toastQueue.push(t, now)
    refreshToasts()
    const inFront = document.visibilityState === 'visible' && document.hasFocus()
    announce(list, inFront, permission, (title, body) => {
      try {
        const n = new Notification(title, { body })
        const t = list.find((x) => x.text === body)
        n.onclick = () => {
          window.focus()
          if (t) pickToast(t)
        }
      } catch {
        // Some browsers refuse to construct one: nothing is posted.
      }
    })
  }

  /** The control's click is the only caller of `Notification.requestPermission()`. */
  async function enableNotifications() {
    if (typeof Notification === 'undefined') return
    try {
      permission = await Notification.requestPermission()
    } catch {
      permission = Notification.permission
    }
  }

  function dismissToast(i: number) {
    toastQueue.remove(i)
    refreshToasts()
  }

  onMount(() => {
    const timer = setInterval(() => {
      toastQueue.tick(Date.now())
      refreshToasts()
    }, 500)
    return () => clearInterval(timer)
  })

  /** The last flash shows for FLASH_LIFE. */
  function flash(text: string) {
    flashText = text
    clearTimeout(flashTimer)
    flashTimer = setTimeout(() => (flashText = null), FLASH_LIFE)
  }

  /** Opens the drawer on `id`; false when the owner keeps unsaved edits instead. */
  function select(id: string): boolean {
    if (id !== selectedId && !confirmDiscard(drawerDirty)) return false
    selectedId = id
    return true
  }

  /** A click on a card: the cursor and the drawer go there, the board has the focus. */
  function pick(id: string) {
    if (select(id)) cursorId = id
    focus = 'board'
  }

  /** Moves the cursor; an open drawer follows it. */
  function moveCursor(id: string | null) {
    if (id === null || id === cursorId) return
    if (selectedId !== null && !select(id)) return
    cursorId = id
  }

  const okTickets = $derived(entries.flatMap((e) => (e.kind === 'ok' ? [e.ticket] : [])))
  const ticketById = (id: string | null): Ticket | null => okTickets.find((t) => t.id === id) ?? null
  const projectNames = $derived(projects.map((p) => p.name))
  const groupsFor = (filter: string | null) => groupByStatus(filterBySearch(filterByProject(entries, filter), search))
  /** Rust `live_ticket`: the selected agent's ticket, else the open ticket (never the bare cursor). */
  const live = $derived(ticketById(agentSel ?? selectedId))
  const rows = $derived(agentRows(okTickets, runner, projects))
  const keyed = $derived(ticketById(keyedTicket(focus, cursorId, selectedId, agentSel)))

  const mac = typeof navigator === 'undefined' ? false : isMac(navigator as never)

  function onkeydown(e: KeyboardEvent) {
    // Enter on a focused button or link is its own click.
    if (e.key === 'Enter' && (e.target as Element | null)?.closest?.('button, a')) return
    const tokenNeeded =
      (keyed !== null && tokenForTicket(keyed, projects) !== null) ||
      (focus === 'projects' && tokenNeededOnProject(projects.find((p) => p.name === projectFilter)))
    const action = keyAction(e, {
      focus,
      inSession,
      typing: isTextTarget(document.activeElement as Element | null),
      overlay: overlay !== null || creating || creatingProject,
      mac,
      singleKeys,
      tokenNeeded,
    })
    if (!action) return
    // Escape closes one layer: an overlay here; an open drawer or dialog keeps its own Escape.
    if (action.name === 'Close' && overlay === null && (selectedId !== null || creating || creatingProject)) return
    e.preventDefault()
    void perform(action)
  }

  /** An agent is selected; the board cursor follows its ticket. */
  function chooseAgent(id: string | null) {
    agentSel = id
    if (id !== null) cursorId = id
  }

  /** Leaves the session pane: xterm lets go of the keys and the agents list takes the focus. */
  async function leaveSession() {
    inSession = false
    focus = 'agents'
    await tick()
    agentsView?.focusList()
  }

  // The agent's session went away while it was open.
  $effect(() => {
    if (inSession && (agentSel === null || keptSession(runner, agentSel) === null)) {
      inSession = false
      flash(NOT_CONNECTED)
    }
  })

  async function perform(a: WebAction) {
    const down = a.dir === 'down'
    switch (a.name) {
      case 'Move':
        if (focus === 'projects') projectFilter = stepProjectRow(projectNames, projectFilter, down)
        else if (focus === 'agents')
          chooseAgent(selectAgent(rows, agentSel, down ? 1 : -1))
        else if (focus === 'drawer')
          document.querySelector('.drawer')?.scrollBy({ top: down ? 80 : -80 })
        else moveCursor(stepCard(groupsFor(projectFilter), cursorId, down))
        break
      case 'Lane':
        moveCursor(stepLane(groupsFor(projectFilter), cursorId, a.dir === 'left' ? 'left' : 'right'))
        break
      case 'Project': {
        const next = stepProject(projectNames, projectFilter, down)
        if (next === null) break
        projectFilter = next
        moveCursor(firstCard(groupsFor(next)))
        break
      }
      case 'Open':
        if (focus === 'projects') focus = 'board'
        else if (cursorId === null) flash(NO_TICKET)
        else select(cursorId)
        break
      case 'NextNeedsYou':
        nextTicket()
        break
      case 'NewTicket':
        creating = true
        break
      case 'NewProject':
        creatingProject = true
        break
      case 'Edit': {
        if (!keyed) return flash(NO_TICKET)
        if (select(keyed.id)) editFocus = true
        break
      }
      case 'MoveCard': {
        if (!keyed) return flash(NO_TICKET)
        const r = stepTarget(keyed.status, a.dir === 'left' ? 'left' : 'right', !!keyed.pr_url)
        if ('err' in r) return flash(r.err)
        await move(keyed, r.ok)
        break
      }
      case 'Queue': {
        if (!keyed) return flash(NO_TICKET)
        const c = queueCheck(keyed)
        if ('err' in c) return flash(c.err)
        await move(keyed, 'queued')
        break
      }
      case 'Unqueue': {
        if (!keyed) return flash(NO_TICKET)
        const c = unqueueCheck(keyed)
        if ('err' in c) return flash(c.err)
        await move(keyed, 'backlog')
        break
      }
      case 'HandBack': {
        if (!live) return flash(NO_TICKET_IN_LIVE)
        try {
          flash(handBackText((await handBack(live.id)).handed_back))
        } catch (e) {
          flash(clean(e instanceof Error ? e.message : String(e)))
        }
        void load()
        break
      }
      case 'ToggleAskBefore': {
        if (!live) return flash(NO_TICKET_IN_LIVE)
        const on = !(runner?.tickets?.find((t) => t.id === live.id)?.held ?? false)
        try {
          await setAskBefore(live.id, on)
          flash(askBeforeText(on))
        } catch (e) {
          flash(clean(e instanceof Error ? e.message : String(e)))
        }
        void load()
        break
      }
      case 'OpenPr': {
        if (!keyed) return flash(NO_TICKET)
        const url = safePrUrl(keyed.pr_url)
        if (!url) return flash(NO_PR(keyed.id))
        window.open(url, '_blank', 'noopener,noreferrer')
        flash(prOpening(url))
        break
      }
      case 'FocusPart': {
        const to = focusPart(focus, a.dir ?? 'right', { agents: true, drawer: selectedId !== null })
        if (to) focus = to
        break
      }
      case 'Close':
        if (overlay !== null) overlay = null
        else {
          toastQueue.clear()
          refreshToasts()
        }
        break
      // Wired by the tasks that build their pieces.
      case 'Keys':
        overlay = { kind: 'keys' }
        break
      case 'Jump':
        overlay = { kind: 'jump' }
        break
      case 'Search':
        await tick()
        searchEl?.focus()
        break
      case 'TokenDialog':
      case 'RefreshAgents':
      case 'RemoveProject':
      case 'EditPlaybook':
      case 'EnterSession':
        if (agentSel === null) flash(NO_AGENT)
        else if (keptSession(runner, agentSel) === null) flash(NOT_CONNECTED_YET)
        else {
          focus = 'agents'
          inSession = true
        }
        break
      case 'NextTab':
        chooseAgent(nextTab(rows, agentSel))
        break
      case 'LeaveSession':
        await leaveSession()
        break
    }
  }

  const JUMP_ACTION: Partial<Record<JumpAct, WebAction>> = {
    NewTicket: { name: 'NewTicket' },
    NewProject: { name: 'NewProject' },
    Open: { name: 'Open' },
    Edit: { name: 'Edit' },
    EditPlaybook: { name: 'EditPlaybook' },
    Queue: { name: 'Queue' },
    Unqueue: { name: 'Unqueue' },
    MoveLeft: { name: 'MoveCard', dir: 'left' },
    MoveRight: { name: 'MoveCard', dir: 'right' },
    OpenPr: { name: 'OpenPr' },
    NextNeedsYou: { name: 'NextNeedsYou' },
    EnterSession: { name: 'EnterSession' },
    HandBack: { name: 'HandBack' },
    AskBefore: { name: 'ToggleAskBefore' },
    TokenDialog: { name: 'TokenDialog' },
    RefreshAgents: { name: 'RefreshAgents' },
    Search: { name: 'Search' },
    Keys: { name: 'Keys' },
  }

  /** Enter in the jump box: closes it, then goes to the ticket or project or runs the command. */
  function runJump(item: JumpItem) {
    overlay = null
    if (item.kind === 'project') {
      projectFilter = item.name
    } else if (item.kind === 'ticket') {
      const t = ticketById(item.id)
      if (!t || !select(item.id)) return
      cursorId = item.id
      projectFilter = filterAfterSelect(projectFilter, t.project)
      focus = 'board'
    } else {
      // ProjectToken has no dispatch yet: its box comes with the project token dialog.
      const a = JUMP_ACTION[item.act]
      if (a) void perform(a)
    }
  }

  function onsearchkey(e: KeyboardEvent) {
    if (e.key !== 'Escape' && e.key !== 'Enter') return
    e.preventDefault()
    e.stopPropagation()
    if (e.key === 'Escape') search = ''
    searchEl?.blur()
  }

  /** `n` and the button: the cursor and the drawer go to the next ticket that needs the owner. */
  function nextTicket() {
    const id = nextNeedsYou(okTickets, cursorId)
    const t = ticketById(id)
    if (!id || !t) return flash(NOTHING_NEEDS_YOU)
    if (!select(id)) return
    cursorId = id
    projectFilter = filterAfterSelect(projectFilter, t.project)
    focus = 'board'
  }

  /** Runs a move; a refused queue opens the drawer with the message, any other error flashes. */
  async function move(t: Ticket, to: Status) {
    let refused = false
    const api = {
      queue: async (id: string) => {
        try {
          return await queue(id)
        } catch (e) {
          refused = e instanceof ApiError && [400, 409, 422].includes(e.status)
          throw e
        }
      },
      unqueue,
      setStatus,
    }
    const err = await runMove(t, to, api)
    if (err !== null) {
      if (to === 'queued' && refused) select(t.id)
      flash(err)
    }
    void load()
  }

  const selected = $derived(
    entries.find((e) => e.kind === 'ok' && e.ticket.id === selectedId) ?? null,
  )

  let listed = false
  const okOf = (l: TicketEntry[]) => l.flatMap((e) => (e.kind === 'ok' ? [e.ticket] : []))
  // Loads may overlap (stream events, drawer actions); only the newest response counts.
  const fetchList = latestWins(
    listTickets,
    (list) => {
      const old = okOf(entries)
      const first = !listed
      listed = true
      entries = list
      error = null
      if (!first) pushToasts(unownedChanges(old, okOf(list), touched, Date.now()))
    },
    (e) => (error = e instanceof Error ? e.message : String(e)),
  )
  // The runner banner is secondary: a failed fetch keeps the last known status.
  const fetchRunner = latestWins(
    getRunnerStatus,
    (s) => (runner = s),
    () => {},
  )
  // The project list is secondary too: a failed fetch keeps the last known list.
  const fetchProjects = latestWins(
    listProjects,
    (list) => {
      projects = list
      pushToasts(tokenWarnings(list, warned))
    },
    () => {},
  )
  // Usage and cost are secondary: a failed fetch keeps the last known value.
  const fetchUsage = latestWins(
    getUsage,
    (u) => (usage = u),
    () => {},
  )
  const fetchCost = latestWins(
    getCostToday,
    (c) => (cost = c),
    () => {},
  )
  function refreshUsage() {
    now = Date.now()
    void fetchUsage()
    void fetchCost()
  }
  onMount(() => {
    const timer = setInterval(refreshUsage, 60_000)
    return () => clearInterval(timer)
  })
  // While any ticket is working or a drawer is open, poll the runner status so the step line and chat stay fresh.
  const anyWorking = $derived(entries.some((e) => e.kind === 'ok' && e.ticket.status === 'working'))
  // An open drawer needs the runner's chat (queued messages, kept session) and its entry too.
  const drawerOpen = $derived(selected?.kind === 'ok')
  $effect(() => {
    if (!anyWorking && !drawerOpen) return
    const timer = setInterval(() => void fetchRunner(), 5000)
    return () => clearInterval(timer)
  })
  let loaded = false
  // Resolves once the ticket list is in, so a drawer that moved its ticket can select the
  // new name only when the list has it.
  function load(): Promise<void> {
    loaded = true
    void fetchRunner()
    void fetchProjects()
    refreshUsage()
    return fetchList()
  }

  onMount(() =>
    // Every (re)connection triggers a load, the first one included. When the stream
    // never connects (no or bad token, server trouble), load once anyway so the board
    // and its error message still show.
    subscribe((m) => {
      if (m) selectedId = followMove(selectedId, m)
      load()
    }, {
      onStatus: (s) => {
        stream = s
        if (s !== 'connected' && !loaded) load()
      },
    }),
  )
</script>

<svelte:window {onkeydown} />

<main>
  <header>
    <h1>millhouse</h1>
    <button type="button" class="new" onclick={() => (creating = true)}>New ticket</button>
    <button type="button" class="new" onclick={() => (creatingProject = true)}>New project</button>
    <button type="button" class="jump" onclick={() => (overlay = { kind: 'jump' })}>
      Jump <kbd>:</kbd><kbd>{mac ? 'cmd-k' : 'ctrl-k'}</kbd>
    </button>
    <span class="grow"></span>
    {#if permission === 'default'}
      <label class="notify">
        <input type="checkbox" checked={false} onchange={enableNotifications} /> Turn on notifications
      </label>
    {/if}
    <label class="search">
      <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true"><circle cx="11" cy="11" r="7"></circle><path d="M20 20l-3.5-3.5"></path></svg>
      <span class="sr">Search</span>
      {#if search !== ''}<span class="active">/</span>{/if}
      <input
        bind:this={searchEl}
        bind:value={search}
        onkeydown={onsearchkey}
        placeholder="Search"
        autocomplete="off"
      />
      {#if search === ''}<kbd>/</kbd>{/if}
    </label>
    {#if stream === 'unauthorized'}
      <p class="error" role="status">
        Access token missing or rejected. Open the URL printed by <code>millhouse serve</code>.
      </p>
    {:else if stream === 'reconnecting'}
      <p class="error" role="status">Connection lost, retrying...</p>
    {:else if error}
      <p class="error" role="status">
        {error} If this persists, open the URL printed by <code>millhouse serve</code>.
      </p>
    {/if}
  </header>
  {#if flashText}
    <p class="flash" role="status">{flashText}</p>
  {/if}
  <div class="layout">
    <div class="rail">
      <ProjectList
        {projects}
        selected={projectFilter}
        vertical
        onselect={(n) => (projectFilter = n)}
        onpart={() => (focus = 'projects')}
      />
      <div class="grow"></div>
      <Usage reading={usage} {cost} {now} />
    </div>
    <div class="main-col">
      <Board
        {entries}
        {projects}
        project={projectFilter}
        {runner}
        {search}
        selectedId={cursorId}
        onselect={pick}
        onnext={nextTicket}
        onpart={() => (focus = 'board')}
        onmove={(t, to) => void move(t, to)}
      />
        <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
        <div class="part" onclick={() => (focus = 'agents')}>
          <Agents
            bind:this={agentsView}
            {rows}
            sel={agentSel}
            {inSession}
            onselect={chooseAgent}
            onenter={() => void perform({ name: 'EnterSession' })}
            onleave={() => void leaveSession()}
            onflash={flash}
          />
        </div>
    </div>
  </div>
</main>

<Toasts toasts={shownToasts} onpick={pickToast} ondismiss={dismissToast} />

{#if selected?.kind === 'ok'}
  <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
  <div class="part" onclick={() => (focus = 'drawer')}>
  <TicketDrawer
    ticket={selected.ticket}
    projects={projects.map((p) => p.name)}
    problems={selected.problems}
    onclose={() => (selectedId = null)}
    onchange={load}
    onmoved={(id) => (selectedId = id)}
    chat={runner?.chat?.[selected.ticket.id] ?? null}
    active={!!runner?.tickets?.some((t) => t.id === selected.ticket.id)}
    spent={runner?.tickets?.find((t) => t.id === selected.ticket.id)?.spent_usd ?? null}
    entry={runner?.tickets?.find((t) => t.id === selected.ticket.id) ?? null}
    onsent={() => void fetchRunner()}
    bind:dirty={drawerDirty}
    escapeEnabled={!creating && !creatingProject && overlay === null}
    bind:editFocus
  />
  </div>
{/if}

{#if overlay?.kind === 'keys'}
  <KeysOverlay
    {mac}
    {singleKeys}
    onsinglekeys={(on) => {
      singleKeys = on
      writeSingleKeys(on, storage())
    }}
    onclose={() => (overlay = null)}
  />
{/if}

{#if overlay?.kind === 'jump'}
  <JumpBox
    ctx={{ tickets: okTickets, projects, project: projectFilter, keyed, agentSel, runner }}
    onrun={runJump}
    onclose={() => (overlay = null)}
  />
{/if}

{#if creating}
  <NewTicket
    projects={projects.map((p) => p.name)}
    oncancel={() => (creating = false)}
    oncreated={(t) => {
      creating = false
      select(t.id)
      load()
    }}
  />
{/if}

{#if creatingProject}
  <NewProject
    oncancel={() => (creatingProject = false)}
    oncreated={(id) => {
      creatingProject = false
      if (id) select(id)
      load()
    }}
  />
{/if}

<style>
  main {
    padding: 1rem;
  }
  header {
    display: flex;
    flex-wrap: wrap;
    align-items: baseline;
    gap: 1rem;
  }
  h1 {
    margin: 0 0 1rem;
    font-size: 1.2rem;
  }
  .new {
    margin: 0 0 1rem;
    font: inherit;
    padding: 0.3rem 0.8rem;
    border-radius: 6px;
    border: 1px solid var(--accent);
    background: var(--accent);
    color: #fff;
    cursor: pointer;
  }
  .jump {
    margin: 0 0 1rem;
    font: inherit;
    padding: 0.3rem 0.8rem;
    border-radius: 6px;
    border: 1px solid var(--accent);
    background: transparent;
    color: var(--accent);
    cursor: pointer;
    display: inline-flex;
    align-items: center;
    gap: 0.4rem;
  }
  kbd {
    font-family: ui-monospace, monospace;
    font-size: 0.74rem;
    border: 1px solid var(--border);
    border-radius: 4px;
    padding: 0 0.35rem;
    background: var(--bg);
    color: var(--text);
  }
  .grow {
    flex: 1;
  }
  .search {
    display: inline-flex;
    align-items: center;
    gap: 0.35rem;
    margin: 0 0 1rem;
    border: 1px solid var(--border);
    border-radius: 6px;
    background: var(--card);
    padding: 0.2rem 0.5rem;
    font-size: 0.85rem;
    color: var(--muted);
  }
  .search input {
    all: unset;
    width: 14rem;
    color: var(--text);
  }
  .search input:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: 2px;
  }
  .sr {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
  }
  .active {
    color: var(--text);
  }
  .layout {
    display: flex;
    gap: 1rem;
  }
  .rail {
    width: 232px;
    flex: none;
    display: flex;
    flex-direction: column;
    gap: 1rem;
    min-height: 0;
  }
  .main-col {
    flex: 1;
    min-width: 0;
  }
  @media (width < 700px) {
    .layout {
      flex-direction: column;
    }
    .rail {
      width: auto;
    }
  }
  .part {
    display: contents;
  }
  .notify {
    margin: 0 0 1rem;
    display: inline-flex;
    align-items: center;
    gap: 0.4rem;
    font-size: 0.85rem;
    color: var(--text);
  }
  .flash {
    margin: 0 0 0.8rem;
    padding: 0.35rem 0.8rem;
    border-right: 3px solid var(--accent);
    background: var(--card);
    text-align: right;
    border-radius: 4px;
    font-size: 0.85rem;
  }
  .error {
    margin: 0 0 1rem;
    font-size: 0.85rem;
    color: #b42318;
  }
</style>
