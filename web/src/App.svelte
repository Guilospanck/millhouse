<script lang="ts">
  import { onDestroy, onMount, tick } from 'svelte'
  import { addComment, ApiError, getCostToday, getRunnerStatus, getUsage, handBack, listProjects, listTickets, queue, refreshAgentSetup, removalPreview, removeProject, setAskBefore, setStatus, unqueue } from './lib/api'
  import { askBeforeText, handBackText, NO_PR, NO_TOKEN_HERE, NO_TICKET_IN_LIVE, prOpening, runMove } from './lib/actions'
  import { agentRows, keptSession, nextTab, selectAgent, staleSelection } from './lib/agents'
  import { NO_AGENT, NOT_CONNECTED, NOT_CONNECTED_YET } from './lib/paste'
  import { cursorAfterProject, escapeLayer, filterAfterSelect, focusPart, keyedTicket, stepCard, stepLane, stepProject, stepProjectRow, toggleDetails } from './lib/board-nav'
  import type { Part } from './lib/board-nav'
  import { isMac, isTextTarget, keyAction } from './lib/keymap'
  import type { WebAction } from './lib/keymap'
  import { queueCheck, stepTarget, unqueueCheck } from './lib/moves'
  import { nextNeedsYou, NOTHING_NEEDS_YOU } from './lib/needs-you'
  import { afterRemoval, clean, NO_PROJECT, NO_TICKET, mayReplaceOverlay, PREVIEW_INCOMPLETE, refreshing, refreshSummary, removeBox } from './lib/project-actions'
  import { readSingleKeys, writeSingleKeys } from './lib/settings'
  import { filterBySearch } from './lib/jump'
  import type { JumpAct, JumpItem } from './lib/jump'
  import { tokenForProject, tokenForTicket, tokenNeededOnProject } from './lib/token-box'
  import { announce, FLASH_LIFE, removedToast, ToastQueue, tokenWarnings, unownedChanges } from './lib/toasts'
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
  import { dialogFocus } from './lib/dialog-focus'
  import JumpBox from './lib/JumpBox.svelte'
  import KeysOverlay from './lib/KeysOverlay.svelte'
  import NewProject from './lib/NewProject.svelte'
  import NewTicket from './lib/NewTicket.svelte'
  import ProjectList from './lib/ProjectList.svelte'
  import type { ProjectAction } from './lib/ProjectList.svelte'
  import PlaybookEditor from './lib/PlaybookEditor.svelte'
  import RemoveProject from './lib/RemoveProject.svelte'
  import TokenBox from './lib/TokenBox.svelte'
  import Usage from './lib/Usage.svelte'
  import Pane from './lib/Pane.svelte'
  import { today } from './lib/usage'
  import StatusLine from './lib/StatusLine.svelte'
  import { statusCounts, statusHints } from './lib/status-line'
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
  let newProjectName = $state('')
  let drawerDirty = $state(false)
  /** Under 1200 px: the rail folds to tiles, the details open over the board, the agents fold to a strip. */
  let narrow = $state(typeof matchMedia === 'function' && matchMedia('(width < 1200px)').matches)
  let agentsOpen = $state(false)
  $effect(() => {
    if (typeof matchMedia !== 'function') return
    const mq = matchMedia('(width < 1200px)')
    const on = () => (narrow = mq.matches)
    on()
    mq.addEventListener('change', on)
    return () => mq.removeEventListener('change', on)
  })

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
  let playbookView = $state<{ requestClose: () => void }>()
  let playbookDirty = $state(false)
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
      changeProject(t.target.project, 'row')
    }
  }

  /** Queues toasts and posts them as system notifications when the page is not in front. */
  function pushToast(t: Toast) {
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
    // Rust `select_ticket`: another ticket than the agent's leaves its session.
    if (id !== agentSel) inSession = false
    return true
  }

  // A box or form over the page leaves the session: its keys must reach the box, not the pane.
  $effect(() => {
    if (overlay !== null || creating || creatingProject) inSession = false
  })

  /** A click on a card: the cursor and the drawer go there, the board has the focus. */
  function pick(id: string) {
    if (select(id)) cursorId = id
    focus = 'board'
    inSession = false
  }

  /** A click outside the agent's session pane leaves the session (`pane_mouse`). */
  function part(p: Part) {
    focus = p
    inSession = false
  }

  /** A project change: the cursor (and, from a project row, the agent) is reset as `step_left` / `step_project` do. */
  function changeProject(next: string | null, by: 'row' | 'step') {
    if (next === projectFilter) return
    // A project row closes the ticket (Rust `Hit::Project`: `app.ticket = None`), unsaved edits asked first.
    if (by === 'row' && selectedId !== null) {
      if (!confirmDiscard(drawerDirty)) return
      selectedId = null
    }
    const r = cursorAfterProject(groupsFor(next), by)
    projectFilter = next
    if (r.clearAgent) agentSel = null
    if (r.cursor === null) cursorId = null
    else {
      // An open drawer follows; when its edits are kept, the cursor still leaves the old project.
      if (selectedId !== null) select(r.cursor)
      cursorId = r.cursor
    }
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
    if (
      action.name === 'Close' &&
      escapeLayer({ overlay: overlay?.kind ?? null, drawer: selectedId !== null, dialog: creating || creatingProject }) === 'other'
    )
      return
    e.preventDefault()
    void perform(action)
  }

  /** An agent is selected; the board cursor follows its ticket. */
  function chooseAgent(id: string | null) {
    if (id !== agentSel) inSession = false
    agentSel = id
    if (id !== null) cursorId = id
  }

  // The drawer closed: its part is gone, the keys go back to the board.
  $effect(() => {
    if (focus === 'drawer' && selectedId === null) focus = 'board'
  })

  // The selected agent left the agents list (Rust `select_from_board`): the selection goes, and so does its session.
  $effect(() => {
    const keep = staleSelection(agentSel, rows.map((r) => r.ticket))
    if (keep !== agentSel && entries.length > 0) {
      agentSel = keep
      inSession = false
    }
  })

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

  /** Opens `next`; false when an open playbook keeps the owner's unsaved edits instead. */
  function openOverlay(next: Overlay): boolean {
    if (!mayReplaceOverlay(overlay?.kind ?? null, playbookDirty, () => confirmDiscard(true))) return false
    if (overlay?.kind === 'playbook') playbookDirty = false
    overlay = next
    return true
  }

  function closePlaybook() {
    overlay = null
    playbookDirty = false
  }

  const errText = (e: unknown) => clean(e instanceof Error ? e.message : String(e))

  /** `D`: asks the server what a removal deletes and keeps, then the dialog asks for the name. */
  async function startRemove(name: string | null): Promise<boolean> {
    if (!name) {
      flash(NO_PROJECT)
      return true
    }
    try {
      const box = removeBox(await removalPreview(name))
      if (!box) {
        flash(PREVIEW_INCOMPLETE)
        return true
      }
      return openOverlay({ kind: 'remove', box })
    } catch (e) {
      flash(errText(e))
      return true
    }
  }

  /** The typed name matched: the removal runs on whether or not the dialog stays open. */
  async function confirmRemoval() {
    if (overlay?.kind !== 'remove') return
    const box = overlay.box
    const names = projectNames
    const showing = () => overlay?.kind === 'remove' && overlay.box.project === box.project
    overlay = { kind: 'remove', box: { ...box, state: { kind: 'removing' } } }
    try {
      await removeProject(box.project, box.code)
      if (showing()) overlay = null
      pushToast(removedToast(box.project))
      if (projectFilter === box.project) cursorId = null
      projectFilter = afterRemoval(names, box.project, projectFilter)
      if (selectedId?.startsWith(`${box.project}/`)) selectedId = null
      void load()
    } catch (e) {
      const message = errText(e)
      if (showing()) overlay = { kind: 'remove', box: { ...box, state: { kind: 'failed', message } } }
      else flash(message)
      void load()
    }
  }

  /** `R`: the Claude setup (skills, plugins, CLAUDE.md) in the project's sandboxes. */
  async function refreshSetup(project: string | null, ticket: string | null) {
    if (!project) return flash(NO_PROJECT)
    flash(refreshing(project))
    try {
      const s = refreshSummary(await refreshAgentSetup(project))
      flash(s.flash)
      if (s.failed && ticket) await addComment(ticket, s.failed).catch(() => {})
    } catch (e) {
      flash(errText(e))
    }
  }

  /** False only when an open playbook's unsaved edits were kept (the owner said no to the discard prompt). */
  function editPlaybook(name: string | null): boolean {
    if (!name) {
      flash(NO_PROJECT)
      return true
    }
    if (overlay?.kind === 'playbook' && overlay.project === name) return true
    return openOverlay({ kind: 'playbook', project: name })
  }

  function projectToken(name: string | null): boolean {
    if (!tokenForProject(projects.find((p) => p.name === name))) {
      flash(NO_TOKEN_HERE)
      return true
    }
    return openOverlay({ kind: 'token', project: name as string })
  }

  /** An item of a project row's menu: the project becomes the board's, then the action runs. */
  function projectAction(name: string, a: ProjectAction) {
    // The filter changes only once the action went ahead: answering no to the discard prompt keeps it.
    if (a === 'remove') void startRemove(name).then((ok) => ok && changeProject(name, 'row'))
    else if (a === 'refresh') {
      changeProject(name, 'row')
      void refreshSetup(name, null)
    } else if ((a === 'playbook' ? editPlaybook(name) : projectToken(name))) changeProject(name, 'row')
  }

  async function perform(a: WebAction) {
    const down = a.dir === 'down'
    switch (a.name) {
      case 'Move':
        if (focus === 'projects') changeProject(stepProjectRow(projectNames, projectFilter, down), 'row')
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
        changeProject(next, 'step')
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
        newProjectName = ''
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
        if (to) part(to)
        break
      }
      case 'Close':
        if (overlay?.kind === 'playbook') playbookView?.requestClose()
        else if (overlay !== null) overlay = null
        else {
          toastQueue.clear()
          refreshToasts()
        }
        break
      case 'Hide': {
        const to = toggleDetails(selectedId, cursorId)
        if (to === null) {
          if (selectedId !== null && confirmDiscard(drawerDirty)) selectedId = null
        } else select(to)
        break
      }
      case 'Keys':
        openOverlay({ kind: 'keys' })
        break
      case 'Jump':
        openOverlay({ kind: 'jump' })
        break
      case 'Search':
        await tick()
        searchEl?.focus()
        break
      case 'TokenDialog':
        // A blocked ticket's box is in its drawer; otherwise the project's own.
        if (keyed && tokenForTicket(keyed, projects)) select(keyed.id)
        else projectToken(projectFilter)
        break
      case 'RefreshAgents':
        await refreshSetup(keyed?.project || projectFilter, keyed?.id ?? null)
        break
      case 'RemoveProject':
        await startRemove(projectFilter)
        break
      case 'EditPlaybook':
        editPlaybook(projectFilter)
        break
      case 'EnterSession':
        if (agentSel === null) flash(NO_AGENT)
        else if (keptSession(runner, agentSel) === null) flash(NOT_CONNECTED_YET)
        else {
          focus = 'agents'
          agentsOpen = true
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
      changeProject(item.name, 'row')
    } else if (item.kind === 'ticket') {
      const t = ticketById(item.id)
      if (!t || !select(item.id)) return
      cursorId = item.id
      projectFilter = filterAfterSelect(projectFilter, t.project)
      focus = 'board'
    } else if (item.act === 'ProjectToken') {
      projectToken(projectFilter)
    } else {
      const a = JUMP_ACTION[item.act]
      if (item.act === 'Open') focus = 'board'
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

<main
  class:narrow
  class:agentsopen={narrow && agentsOpen}
  style:--detw={selected?.kind === 'ok' && !narrow ? '340px' : '0px'}
>
  <div class="layout">
    <Pane
      class="rail"
      title={narrow ? '⌂' : 'projects'}
      label="projects"
      focused={focus === 'projects'}
    >
      {#snippet right()}{#if !narrow}[{/if}{/snippet}
      <div class="railbody">
        <ProjectList
          {projects}
          selected={projectFilter}
          onselect={(n) => changeProject(n, 'row')}
          onaction={projectAction}
          onpart={() => part('projects')}
          onnew={() => (creatingProject = true)}
          compact={narrow}
        />
        <div class="grow"></div>
        <Usage reading={usage} {cost} {now} compact={narrow} />
      </div>
    </Pane>
    <Pane
      class="boardpane {overlay?.kind === 'playbook' ? 'tall' : ''}"
      title="board"
      sub={projectFilter ?? 'all projects'}
      focused={focus === 'board'}
    >
      {#snippet right()}
        <input
          class="search"
          bind:this={searchEl}
          bind:value={search}
          onkeydown={onsearchkey}
          placeholder="/ search"
          aria-label="Search"
          autocomplete="off"
        />
      {/snippet}
      <div class="body">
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
      {#if overlay?.kind === 'playbook'}
        {#key overlay.project}
          <PlaybookEditor
            bind:this={playbookView}
            bind:dirty={playbookDirty}
            project={overlay.project}
            onsaved={closePlaybook}
            onclose={closePlaybook}
            onflash={flash}
          />
        {/key}
      {/if}
        <div class="board-wrap" class:away={overlay?.kind === 'playbook'}>
      <Board
        {entries}
        {projects}
        project={projectFilter}
        {runner}
        {search}
        selectedId={cursorId}
        onselect={pick}
        onpart={() => part('board')}
        onmove={(t, to) => void move(t, to)}
      />
        </div>
      </div>
    </Pane>
    {#if overlay?.kind !== 'playbook'}
        <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
        <div class="part agents-cell" onclick={() => (focus = 'agents')}>
          <Agents
            bind:this={agentsView}
            {rows}
            focused={focus === 'agents'}
            sel={agentSel}
            {inSession}
            onselect={chooseAgent}
            onenter={() => void perform({ name: 'EnterSession' })}
            onleave={() => void leaveSession()}
            onflash={flash}
            compact={narrow && !agentsOpen}
            ontoggle={narrow
              ? () => {
                  if (agentsOpen) inSession = false
                  agentsOpen = !agentsOpen
                }
              : undefined}
          />
        </div>
    {/if}
    <StatusLine
      counts={statusCounts(okTickets)}
      cost={today(cost).total}
      flash={flashText}
      hints={statusHints(mac)}
      notify={permission === 'default'}
      onnotify={enableNotifications}
      onhint={(a) => void perform(a)}
    />
{#if selected?.kind === 'ok'}
  {#if narrow}<div class="detscrim" role="presentation" onclick={() => confirmDiscard(drawerDirty) && (selectedId = null)}></div>{/if}
  <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
  <div class="part" onclick={() => part('drawer')}>
  <TicketDrawer
    ticket={selected.ticket}
    {projects}
    onnewproject={(name) => {
      newProjectName = name
      creatingProject = true
    }}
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
    escapeEnabled={!creating && !creatingProject && (overlay === null || overlay.kind === 'playbook')}
    keysOn={!inSession && overlay === null && !creating && !creatingProject}
    bind:editFocus
  />
  </div>
{/if}
  </div>
</main>

<Toasts toasts={shownToasts} onpick={pickToast} ondismiss={dismissToast} />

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

{#if overlay?.kind === 'remove'}
  {@const name = overlay.box.project}
  <RemoveProject
    box={overlay.box}
    entry={projects.find((p) => p.name === name)}
    onconfirm={() => void confirmRemoval()}
    onclose={() => (overlay = null)}
  />
{/if}

{#if overlay?.kind === 'token'}
  <div class="scrim" role="presentation" onclick={() => (overlay = null)}></div>
  <div class="dlg narrow">
    <Pane title="github token" class="dlgp">
      {#snippet right()}esc{/snippet}
      <div class="dlg-body" role="dialog" aria-modal="true" aria-label="GitHub token" use:dialogFocus>
        <TokenBox project={overlay.project} forProject ondone={() => void load()} />
        <div class="dfoot">
          <span></span>
          <span class="btns"><button type="button" class="btn" onclick={() => (overlay = null)}>close <span class="k">esc</span></button></span>
        </div>
      </div>
    </Pane>
  </div>
{/if}

{#if creating}
  <NewTicket
    {projects}
    onnewproject={(name) => {
      newProjectName = name
      creatingProject = true
    }}
    escapeEnabled={!creatingProject}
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
    name={newProjectName}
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
    box-sizing: border-box;
    height: 100vh;
    display: grid;
    grid-template-columns: 232px minmax(0, 1fr) var(--detw, 0);
    grid-template-rows: minmax(0, 1fr) minmax(0, 300px) 20px;
    gap: 12px 4px;
    padding: 10px 6px 2px;
  }
  .layout {
    display: contents;
  }
  .grow {
    flex: 1;
  }
  :global(.rail) {
    grid-column: 1;
    grid-row: 1 / 3;
  }
  .railbody {
    height: 100%;
    display: flex;
    flex-direction: column;
    min-height: 0;
    overflow: auto;
  }
  :global(.boardpane) {
    grid-column: 2;
    grid-row: 1;
  }
  :global(.boardpane.tall) {
    grid-row: 1 / 3;
  }
  .body {
    height: 100%;
    box-sizing: border-box;
    padding: 10px 8px 4px;
    overflow: auto;
  }
  .part.agents-cell :global(.agentspane) {
    height: 100%;
    box-sizing: border-box;
  }
  .part.agents-cell {
    display: block;
    grid-column: 2;
    grid-row: 2;
    min-height: 0;
  }
  .search {
    all: unset;
    width: 16ch;
    color: var(--faint);
  }
  .search:focus-visible {
    outline: 1px solid var(--focus);
    outline-offset: 1px;
  }
  .part {
    display: contents;
  }
  :global(.drawer) {
    grid-column: 3;
    grid-row: 1 / 3;
  }
  .board-wrap {
    display: contents;
  }
  .board-wrap.away {
    display: none;
  }
  @media (width < 1200px) {
    main {
      grid-template-columns: 44px minmax(0, 1fr);
      grid-template-rows: minmax(0, 1fr) 44px 20px;
    }
    main.agentsopen {
      grid-template-rows: minmax(0, 1fr) minmax(0, 300px) 20px;
    }
    :global(.drawer) {
      position: fixed;
      right: 6px;
      top: 10px;
      bottom: 22px;
      width: min(340px, 100vw);
      z-index: 10;
      background: var(--bg);
    }
    .detscrim {
      position: fixed;
      top: 0;
      bottom: 0;
      left: 56px;
      right: 0;
      background: rgba(10, 10, 10, 0.62);
      z-index: 9;
    }
  }
  .error {
    margin: 0 0 8px;
    padding: 4px 8px;
    border: 1px solid var(--fail);
    border-radius: 4px;
    color: var(--fail);
  }
</style>
