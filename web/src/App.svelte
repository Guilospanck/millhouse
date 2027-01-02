<script lang="ts">
  import { onDestroy, onMount, tick, untrack } from 'svelte'
  import { addComment, ApiError, getCostToday, getOverview, getRunnerStatus, getImagePreview, confirmImage, getToolchains, getUsage, handBack, listComputers, listProjects, listTickets, putToolchains, queue, refreshAgentSetup, removalPreview, removeProject, setAskBefore, setStatus, unqueue } from './lib/api'
  import { askBeforeText, handBackText, NO_PR, NO_TOKEN_HERE, NO_TICKET_IN_LIVE, prOpening, repoPage, runMove } from './lib/actions'
  import { agentRows, keptSession, nextTab, overviewAgentRows, selectAgent, staleSelection } from './lib/agents'
  import type { AgentRow } from './lib/agents'
  import { NO_AGENT, NOT_CONNECTED, NOT_CONNECTED_YET } from './lib/paste'
  import { cursorAfterProject, escapeLayer, filterAfterSelect, focusPart, keyedTicket, stepCard, stepLane, stepProject } from './lib/board-nav'
  import { clampEdge, closesDetails, DEFAULT_LAYOUT, focusOn, isDefault, NEEDS_WIDE, pageGrid, PARTS, readLayout, resetEdge, resize, toggle, visible, writeLayout, zoomed, zoomToggle } from './lib/layout'
  import type { Edge, Layout } from './lib/layout'
  import { answerKeysOn } from './lib/question'
  import { focusReturn, keyClicks, rowFocus, selectedRow, strayFocus } from './lib/part-focus'
  import type { RowKeys } from './lib/part-focus'
  import type { Part } from './lib/board-nav'
  import { isKeyboardControl, isMac, isTextTarget, keyAction } from './lib/keymap'
  import type { WebAction } from './lib/keymap'
  import { queueCheck, stepTarget, unqueueCheck } from './lib/moves'
  import { nextNeedsYouAnywhere, NOTHING_NEEDS_YOU } from './lib/needs-you'
  import { afterRemoval, clean, NO_PROJECT, NO_TICKET, mayReplaceOverlay, PREVIEW_INCOMPLETE, refreshing, refreshSummary, removeBox } from './lib/project-actions'
  import { readSingleKeys, writeSingleKeys } from './lib/settings'
  import { filterBySearch } from './lib/jump'
  import type { JumpAct, JumpItem } from './lib/jump'
  import { tokenForProject, tokenForTicket } from './lib/token-box'
  import { announce, claudeTokenWarnings, FLASH_LIFE, noteBoardAsked, notToastedAgain, overviewChanges, removedToast, ToastQueue, tokenWarnings, unownedChanges } from './lib/toasts'
  import type { Toast } from './lib/toasts'
  import { touched } from './lib/own'
  import Toasts from './lib/Toasts.svelte'
  import type { RemoveBox } from './lib/project-actions'
  import { subscribe, subscribeOverview } from './lib/events'
  import * as bf from './lib/board-follow'
  import { followMove } from './lib/ids'
  import Board from './lib/Board.svelte'
  import AddComputer from './lib/AddComputer.svelte'
  import RemoveComputer from './lib/RemoveComputer.svelte'
  import { chooseComputer, currentComputer, leaveShown, setThisComputer, thisComputer } from './lib/computer'
  import { boardTitleParts, groupRows, rowKey, stepLeft, walkGroups } from './lib/left'
  import Agents from './lib/Agents.svelte'
  import { confirmDiscard, groupByStatus, safePrUrl } from './lib/board'
  import { latestWins } from './lib/latest'
  import { contextOf, defaultComputer, defaultProject, filterByProject, reachableComputers } from './lib/projects'
  import { dialogFocus, giveFocus, onGiveBack, restoringFocus } from './lib/dialog-focus'
  import JumpBox from './lib/JumpBox.svelte'
  import KeysOverlay from './lib/KeysOverlay.svelte'
  import NewProject from './lib/NewProject.svelte'
  import NewTicket from './lib/NewTicket.svelte'
  import ProjectList from './lib/ProjectList.svelte'
  import type { ProjectAction } from './lib/ProjectList.svelte'
  import PlaybookEditor from './lib/PlaybookEditor.svelte'
  import RemoveProject from './lib/RemoveProject.svelte'
  import Toolchains from './lib/Toolchains.svelte'
  import ImageBox from './lib/ImageBox.svelte'
  import { autoOpenTarget, imageBox, sentLines as imageSentLines, waitsForImage } from './lib/image-box'
  import type { ImageBox as ImageBoxState } from './lib/image-box'
  import { NO_TOOLCHAINS_ANSWER, savedLines, toolchainsBox } from './lib/toolchains'
  import type { ToolchainsBox } from './lib/toolchains'
  import TokenBox from './lib/TokenBox.svelte'
  import ClaudeTokenBox from './lib/ClaudeTokenBox.svelte'
  import ContextsBox from './lib/ContextsBox.svelte'
  import Usage from './lib/Usage.svelte'
  import Pane from './lib/Pane.svelte'
  import { today, usd } from './lib/usage'
  import StatusLine from './lib/StatusLine.svelte'
  import { claudeTokenWarning, overviewCounts, statusCounts, statusHints } from './lib/status-line'
  import TicketDrawer from './lib/TicketDrawer.svelte'
  import type { EventsStatus } from './lib/events'
  import type { ComputerEntry, CostToday, ProjectEntry, RunnerStatus, Status, Summary, Ticket, TicketEntry, UsageReading } from './lib/types'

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
  /** The computers of the list (this Mac first) and the one whose board is shown. */
  let computers = $state<ComputerEntry[]>([{ name: thisComputer(), local: true }])
  /** This computer's name: the page learns it from the server (`learnThis`). */
  let here = $state(thisComputer())
  /** The computer whose board is shown; it changes with the selection (`selectBoard`). */
  let shown = $state(currentComputer() ?? thisComputer())
  const remote = $derived(shown !== here)
  /** What `/api/overview` says of every computer, this Mac first. */
  let overview = $state<Summary[]>([])
  /** The board's projects are in (and its computer is on): the group of `shown` is drawn from the board. */
  let boardLoaded = $state(false)
  /** The computers a new project can be made on now. */
  const offered = $derived(reachableComputers(overview, here))
  const summaryOf = (name: string) => overview.find((s) => s.name === name)
  /** The board went off and its computer is not up again yet (`App::off`; see `bf.followLink`). */
  let wentOff = $state(false)
  const linkState = $derived(summaryOf(shown)?.state)
  /** The board's computer is off, or its server is not running, or it is connecting again after going off: its board is empty. */
  const boardOff = $derived(bf.boardIsOff(linkState, wentOff))
  /** What the board, and a key that acts on it, says while its computer is off (`off_text`). */
  const offText = $derived(bf.offText(clean(shown), linkState, wentOff))
  let addingComputer = $state(false)
  let removingComputer = $state<string | null>(null)
  /** A dialog of its own is open (it keeps its own Escape). */
  const dialogOpen = $derived(creating || creatingProject || addingComputer || removingComputer !== null)
  const baseTitle = typeof document === 'undefined' ? '' : document.title
  $effect(() => {
    if (typeof document !== 'undefined') document.title = remote ? `millhouse · ${shown}` : baseTitle
  })
  /** Under 1200 px: the rail folds to tiles, the details open over the board, the agents fold to a strip. */
  let narrow = $state(typeof matchMedia === 'function' && matchMedia('(width < 1200px)').matches)
  let agentsOpen = $state(false)
  /** Bumped by a click on the agents part while in a session: the terminal takes the keyboard back. */
  let refocus = $state(0)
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
    | { kind: 'toolchains'; box: ToolchainsBox }
    | { kind: 'image'; box: ImageBoxState }
    | { kind: 'playbook'; project: string }
    | { kind: 'token'; project: string }
    | { kind: 'claude-token' }
    | { kind: 'contexts' }

  let focus = $state<Part>('board')
  let cursorId = $state<string | null>(null)
  let overlay = $state<Overlay | null>(null)
  let singleKeys = $state(readSingleKeys(storage()))
  /** The owner's layout of the wide page, remembered in this browser; `hidden` never names the details part. */
  let layout = $state.raw<Layout>(readLayout(storage()))
  let dragging = $state<Edge | null>(null)
  let mainEl = $state<HTMLElement>()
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

  /**
   * The layout in effect. The details part is on screen only while a ticket is open. The
   * narrow page has its own fixed parts, and an open playbook takes the whole middle.
   */
  const eff = $derived.by((): Layout => {
    const drawer: Part[] = selected?.kind === 'ok' ? [] : ['drawer']
    if (narrow) return { ...DEFAULT_LAYOUT, hidden: drawer }
    if (overlay?.kind === 'playbook') {
      return { hidden: [...layout.hidden.filter((p) => p !== 'board' && p !== 'agents'), 'agents', ...drawer], zoom: null, sizes: layout.sizes }
    }
    return { ...layout, hidden: [...layout.hidden, ...drawer] }
  })
  const grid = $derived(pageGrid(eff))
  const zoom = $derived(zoomed(eff))

  /** Changes the layout and remembers it (the zoom is not kept, as in the terminal app). */
  function setLayout(next: Layout) {
    layout = { ...next, hidden: next.hidden.filter((p) => p !== 'drawer') }
    writeLayout(layout, storage())
  }

  /** Expands or collapses the agents strip of the narrow page. */
  function toggleAgentsStrip() {
    if (agentsOpen) inSession = false
    agentsOpen = !agentsOpen
  }

  /** `[` `-` `=` `]` and the keys in the part titles: hide or show a part. */
  function hidePart(p: Part) {
    if (overlay !== null || dialogOpen) return
    // Narrow: `=` is the strip's expand/collapse, as its title says.
    if (narrow && p === 'agents') return toggleAgentsStrip()
    if (narrow && p !== 'drawer') return flash(NEEDS_WIDE)
    const r = toggle(eff, focus, p)
    const [has, wants] = [visible(eff, 'drawer'), visible(r.layout, 'drawer')]
    if (closesDetails(p, has, wants)) {
      // Closing the details part closes its ticket: unsaved edits are asked about first.
      if (!confirmDiscard(drawerDirty)) return
      selectedId = null
    } else if (!has && wants && (cursorId === null || !select(cursorId)) && p === 'drawer') {
      return flash(NO_TICKET)
    }
    if (!narrow) setLayout(r.layout)
    focus = r.focus
    // The agent's session is not on screen any more.
    if (!visible(r.layout, 'agents')) inSession = false
  }

  /** `z`: zoom the focused part, or go back. */
  function toggleZoom() {
    if (narrow) return flash(NEEDS_WIDE)
    setLayout(zoom !== null ? { ...layout, zoom: null } : zoomToggle({ ...layout, zoom: null }, focus))
  }

  // The focus is always on a part that is on screen; with nothing left on screen (the
  // details part closed while it was the only one), the board comes back.
  $effect(() => {
    if (PARTS.every((p) => !visible(eff, p))) setLayout({ ...layout, hidden: layout.hidden.filter((p) => p !== 'board') })
    else if (!visible(eff, focus)) focus = focusOn(eff, focus)
  })

  // Something moved the focus to another part than the zoomed one (the next ticket that
  // needs you, a toast, going into a session), or the zoomed part left the screen (its
  // ticket closed): the zoom ends.
  $effect(() => {
    if (layout.zoom !== null && (zoom === null || focus !== zoom)) setLayout({ ...layout, zoom: null })
  })

  /** Where a dragged edge is, in per-mille of what it divides. */
  function edgeAt(e: Edge, ev: PointerEvent): number | null {
    if (!mainEl) return null
    const r = mainEl.getBoundingClientRect()
    const cs = getComputedStyle(mainEl)
    const [left, right] = [r.left + parseFloat(cs.paddingLeft), r.right - parseFloat(cs.paddingRight)]
    if (e === 'left') return clampEdge(e, ((ev.clientX - left) / (right - left)) * 1000, right - left)
    if (e === 'details') return clampEdge(e, ((right - ev.clientX) / (right - left)) * 1000, right - left)
    const b = mainEl.querySelector('.boardpane')?.getBoundingClientRect()
    const a = mainEl.querySelector('.agents-cell')?.getBoundingClientRect()
    if (!b || !a) return null
    return clampEdge(e, ((ev.clientY - b.top) / (a.bottom - b.top)) * 1000, a.bottom - b.top)
  }

  function dragStart(e: Edge, ev: PointerEvent) {
    if (ev.button !== 0) return
    ev.preventDefault()
    ;(ev.currentTarget as Element).setPointerCapture?.(ev.pointerId)
    dragging = e
  }

  function dragMove(e: Edge, ev: PointerEvent) {
    if (dragging !== e) return
    const v = edgeAt(e, ev)
    if (v !== null && v !== layout.sizes[e]) layout = resize(layout, e, v)
  }

  /** The button went up: the sizes are saved. */
  function dragEnd(e: Edge) {
    if (dragging !== e) return
    dragging = null
    writeLayout(layout, storage())
  }

  const toastQueue = new ToastQueue()
  const warned = new Set<string>()
  /** The Claude providers whose bad token was toasted (while it stays bad). */
  const claudeWarned = new Set<string>()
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
    if ('computer' in t.target) {
      const { computer, ticket } = t.target
      selectBoard(computer, summaryOf(computer)?.agents.find((a) => a.ticket === ticket)?.project ?? null, ticket)
      focus = 'board'
    } else if ('ticket' in t.target) {
      const id = t.target.ticket
      const tk = ticketById(id)
      if (!tk || !select(id)) return
      cursorId = id
      projectFilter = filterAfterSelect(projectFilter, tk.project)
      focus = 'board'
    } else if ('project' in t.target) {
      changeProject(t.target.project, 'row')
    } else if ('claudeToken' in t.target) {
      openOverlay({ kind: 'claude-token' })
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
    // Opening the details part while another part is zoomed: the zoom ends so it shows.
    if (selectedId === null && layout.zoom !== null) setLayout({ ...layout, zoom: null })
    selectedId = id
    // Rust `select_ticket`: another ticket than the agent's leaves its session.
    if (id !== agentSel) inSession = false
    return true
  }

  // A box or form over the page leaves the session: its keys must reach the box, not the pane.
  $effect(() => {
    if (overlay !== null || dialogOpen) inSession = false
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

  /** A part's hide glyph: the click neither selects the part going away nor leaves the browser's focus on it. */
  function hideClick(p: Part) {
    return (e: MouseEvent) => {
      e.stopPropagation()
      hidePart(p)
    }
  }
  const keepFocus = (e: MouseEvent) => e.preventDefault()

  /** The browser's focus came into a part: the owner chose it (a field, Tab), unless a closing box gives the focus back. */
  function focusIn(p: Part) {
    if (!restoringFocus()) part(p)
  }

  /** What the last mouse or touch press was on: a control it focused is not one the keyboard reached. */
  let pressed: EventTarget | null = null

  // The browser's focus follows the selected part: a click can have left it in another part
  // (a project row, a field), where Enter and typed text would still go.
  $effect(() => {
    const el = document.activeElement
    if (strayFocus(el, focus)) (el as HTMLElement).blur()
  })

  // A closing dialog gives the focus back to where it came from only while that is still the
  // selection; else to the selected row of the selected part, or to nothing (the page keys).
  // After a tick: the dialog's action (a jump) has redrawn the parts by then.
  onMount(() => {
    onGiveBack((before) => {
      void tick().then(() => {
        // Something else took the focus meanwhile (the session's terminal, another dialog).
        if (document.activeElement && document.activeElement !== document.body) return
        const el = before as unknown as HTMLElement
        const to = focusReturn(el, focus, rowKeys)
        if (to === 'back') return el.isConnected && giveFocus(el)
        const key = rowKeys[focus]
        const row = to === 'row' && key != null ? document.querySelector<HTMLElement>(`[data-part="${focus}"] [data-row="${CSS.escape(key)}"]`) : null
        if (row) giveFocus(row)
      })
    })
    return () => onGiveBack(null)
  })

  // ...and the selected row: after the keys move a selection, the row a click focused hands
  // the focus to the selected one, so its focus ring and Enter agree with the highlight.
  $effect(() => {
    const el = document.activeElement as HTMLElement | null
    const to = rowFocus(el, rowKeys)
    if (to === undefined) return
    const next = to === null ? null : el?.closest('[data-part]')?.querySelector<HTMLElement>(`[data-row="${CSS.escape(to)}"]`)
    if (next) next.focus({ preventScroll: true })
    else el?.blur()
  })

  /** A project change: the cursor (and, from a project row, the agent) is reset as `step_left` / `step_project` do. */
  function changeProject(next: string | null, by: 'row' | 'step') {
    // A project row of the project already selected still leaves the ticket, as `step_left` does.
    if (next === projectFilter && !(by === 'row' && (cursorId !== null || selectedId !== null))) return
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

  /** An agent row of the left part (Rust `Hit::Agent`): its ticket is selected, with its project. */
  function pickLeftAgent(id: string) {
    const t = ticketById(id)
    if (!t) return
    if (selectedId !== null && !select(id)) return
    cursorId = id
    if (t.project) projectFilter = t.project
  }

  /** The first project of a computer's group, as the overview lists it. */
  const firstProjectOf = (computer: string): string | null => groups.find((g) => g.name === computer)?.rows[0]?.name ?? summaryOf(computer)?.projects[0]?.name ?? null

  /** A ticket to select once the board of the computer just chosen has it. */
  let pendingTicket: string | null = null
  /** Bumped when the board's computer changes or goes off: an answer of the board before is dropped. */
  let boardGen = 0
  const STALE = new Error('stale')

  /** The board's state that `board-follow.ts` decides on. */
  const follow = (): bf.Follow => ({ computer: shown, project: projectFilter, cursor: cursorId, drawer: selectedId, agentSel, inSession, gen: boardGen, loaded: boardLoaded, pending: pendingTicket, wentOff })
  /** Applies a decision of `board-follow.ts`. */
  function applyFollow(f: bf.Follow) {
    shown = f.computer
    projectFilter = f.project
    cursorId = f.cursor
    selectedId = f.drawer
    agentSel = f.agentSel
    inSession = f.inSession
    boardGen = f.gen
    boardLoaded = f.loaded
    pendingTicket = f.pending
    wentOff = f.wentOff
  }

  /** The board's data goes (another board, or its computer is off). */
  function clearData() {
    entries = []
    runner = null
    projects = []
    usage = null
    cost = null
    boardLoaded = false
    listed = false
    error = null
  }

  /** Shows the board of `computer`: its project, and the ticket once the board has it. No question asked. */
  function showBoard(computer: string, project: string | null, ticket: string | null) {
    chooseComputer(computer)
    clearData()
    applyFollow(bf.showBoard(follow(), computer, project, ticket))
    drawerDirty = false
  }

  /** Does what a selection decided (`bf.selectBoard`, `bf.chooseComputerRow`). The drawer's discard prompt comes before another board. */
  function applyChoice(c: bf.Choice) {
    switch (c.kind) {
      case 'ticket':
        return pickLeftAgent(c.ticket)
      case 'project':
        return changeProject(c.project, 'row')
      case 'board':
        if (!confirmDiscard(drawerDirty)) return
        return showBoard(c.computer, c.project, c.ticket)
    }
  }

  /**
   * Selects a project (or a ticket) of any computer. On another computer the board follows:
   * its data is cleared and loaded again (`choose`, src/tui/actions/select.rs).
   */
  function selectBoard(computer: string, project: string | null, ticket: string | null = null) {
    applyChoice(bf.selectBoard(shown, computer, project, ticket))
  }

  /** A click on a computer's header (or its jump box line): its first project; the computer shown keeps its project. */
  function chooseComputerRow(name: string) {
    applyChoice(bf.chooseComputerRow(shown, projectFilter, name, firstProjectOf(name)))
  }

  /** The agent row of the left part: an agent of this board, or of another computer (its board is shown). */
  function pickLeftRow(computer: string, id: string) {
    selectBoard(computer, summaryOf(computer)?.agents.find((a) => a.ticket === id)?.project ?? null, id)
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
  const boardRows = $derived(agentRows(okTickets, runner, projects, shown))
  /** The agents of every computer, grouped as `<computer> › <project>`. */
  const rows = $derived(overviewAgentRows(overview, shown, boardRows))
  const keyed = $derived(ticketById(keyedTicket(focus, cursorId, selectedId, agentSel)))

  /** The left part's rows, as the terminal app draws them: projects, each with its agents. */
  const groups = $derived(
    groupRows(overview, { computer: shown, projects, tickets: okTickets, runner, loaded: boardLoaded, off: boardOff }, { computer: shown, project: projectFilter, ticket: cursorId }, now),
  )
  const leftWalk = $derived(walkGroups(groups))
  /** The cursor's ticket when it is one of the left part's agent rows of the board's computer. */
  const leftTicket = $derived(leftWalk.some((r) => 'ticket' in r && r.computer === shown && r.ticket === cursorId) ? cursorId : null)

  /** The selected row of each part with rows, as its button's `data-row`. */
  const rowKeys = $derived<RowKeys>({
    board: cursorId,
    agents: agentSel === null ? null : `${shown}|${agentSel}`,
    projects: leftTicket !== null ? rowKey({ computer: shown, ticket: leftTicket, project: projectFilter ?? '' }) : rowKey({ computer: shown, project: projectFilter ?? '' }),
  })

  // As in the terminal app, a project is always selected once there is one: the first.
  $effect(() => {
    if (projectFilter === null && projects.length > 0) projectFilter = projects[0].name
  })


  /** The bottom line counts across computers (before the first overview: the board's). */
  const statusLine = $derived.by(() => {
    if (overview.length === 0) return { counts: statusCounts(okTickets), cost: today(cost).total }
    const c = overviewCounts(overview)
    return { counts: { needs: c.needs, working: c.working }, cost: usd(c.today) }
  })

  const mac = typeof navigator === 'undefined' ? false : isMac(navigator as never)
  /** The left part is on a GitHub project's row (no ticket): `t` opens its token box, as the bottom line says. */
  const tokenOnLeft = $derived(focus === 'projects' && cursorId === null && tokenForProject(projects.find((p) => p.name === projectFilter)))

  function onkeydown(e: KeyboardEvent) {
    // Tab moves the focus by keyboard: what it reaches was not pressed.
    if (e.key === 'Tab') pressed = null
    // Enter on a focused button or link is its own click, but on the selected row it is the page's Enter.
    if (e.key === 'Enter' && keyClicks(e.target as Element | null, rowKeys)) return
    // Space on the selected row does nothing, as from the keys alone (its click would toggle or reopen it).
    if (e.key === ' ' && selectedRow(e.target as Element | null, rowKeys)) {
      e.preventDefault()
      return
    }
    // Escape leaves the zoom first (the terminal app's `esc`), also from a field of the zoomed part.
    if (e.key === 'Escape' && zoom !== null && !inSession && overlay === null && !dialogOpen && !e.defaultPrevented) {
      e.preventDefault()
      setLayout({ ...layout, zoom: null })
      return
    }
    const tokenNeeded = (keyed !== null && tokenForTicket(keyed, projects) !== null) || tokenOnLeft
    const action = keyAction(e, {
      focus,
      inSession,
      typing:
        isTextTarget(document.activeElement as Element | null) ||
        isKeyboardControl(document.activeElement as Element | null, !!document.activeElement?.contains(pressed as Node | null)),
      overlay: overlay !== null || dialogOpen,
      mac,
      singleKeys,
      tokenNeeded,
    })
    if (!action) return
    // Escape closes one layer: an overlay here; an open drawer or dialog keeps its own Escape.
    if (
      action.name === 'Close' &&
      escapeLayer({ overlay: overlay?.kind ?? null, drawer: selectedId !== null, dialog: dialogOpen }) === 'other'
    )
      return
    e.preventDefault()
    void perform(action)
  }

  /** An agent is selected; the board cursor follows its ticket. */
  function chooseAgent(row: AgentRow | null) {
    if (row !== null && row.computer !== shown) return selectBoard(row.computer, row.project, row.ticket)
    const id = row?.ticket ?? null
    if (id !== agentSel) inSession = false
    agentSel = id
    if (id !== null) cursorId = id
  }

  // The selected agent left the agents list (Rust `select_from_board`): the selection goes, and so does its session.
  $effect(() => {
    const keep = staleSelection(agentSel, boardRows.map((r) => r.ticket))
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

  /** `T`: asks the server for the project's toolchains and the catalog, then the box opens. */
  async function openToolchains(name: string | null): Promise<boolean> {
    if (!name) {
      flash(NO_PROJECT)
      return true
    }
    try {
      const box = toolchainsBox(await getToolchains(name))
      if (!box) {
        flash(NO_TOOLCHAINS_ANSWER)
        return true
      }
      return openOverlay({ kind: 'toolchains', box })
    } catch (e) {
      flash(errText(e))
      return true
    }
  }

  /** The image box of a project: the server's preview first (osh checks the Dockerfile). */
  async function openImage(name: string): Promise<boolean> {
    try {
      const box = imageBox(await getImagePreview(name))
      if (!box) {
        flash("the server's image preview was incomplete")
        return true
      }
      return openOverlay({ kind: 'image', box })
    } catch (e) {
      flash(errText(e))
      return true
    }
  }

  /** An answer in the image box, with its code: the box then says what happens now. */
  async function confirmImageAnswer(answer: string) {
    if (overlay?.kind !== 'image') return
    const box = overlay.box
    const showing = () => overlay?.kind === 'image' && overlay.box.project === box.project && overlay.box.phase.kind === 'sending'
    overlay = { kind: 'image', box: { ...box, error: null, phase: { kind: 'sending', answer } } }
    try {
      const lines = imageSentLines(await confirmImage(box.project, box.code, answer))
      if (showing() && overlay?.kind === 'image') overlay = { kind: 'image', box: { ...overlay.box, phase: { kind: 'sent', lines } } }
      else flash(`image of ${box.project}: ${lines.join('; ')}`)
    } catch (e) {
      const message = errText(e)
      if (showing() && overlay?.kind === 'image') overlay = { kind: 'image', box: { ...overlay.box, phase: { kind: 'choosing' }, error: message } }
      else flash(message)
    }
    void load()
  }

  /** Tickets waiting for a new image whose box opened on its own already: once for each. */
  const imageSeen = new Set<string>()
  $effect(() => {
    for (const id of [...imageSeen]) {
      const t = ticketById(id)
      if (!t || !waitsForImage(t)) imageSeen.delete(id)
    }
    const target = autoOpenTarget([selectedId, cursorId], okTickets, imageSeen, overlay !== null, inSession)
    if (target) {
      imageSeen.add(target.ticket)
      void openImage(target.project)
    }
  })

  /** `enter` in the box: the list goes to the server; the box then says what happens and when. */
  async function saveToolchains(ids: string[]) {
    if (overlay?.kind !== 'toolchains') return
    const box = overlay.box
    const showing = () => overlay?.kind === 'toolchains' && overlay.box.project === box.project && overlay.box.phase.kind === 'saving'
    overlay = { kind: 'toolchains', box: { ...box, error: null, phase: { kind: 'saving' } } }
    try {
      const done = await putToolchains(box.project, ids)
      const lines = savedLines(done)
      if (showing() && overlay?.kind === 'toolchains') overlay = { kind: 'toolchains', box: { ...overlay.box, phase: { kind: 'saved', lines } } }
      else flash(`toolchains of ${box.project} saved: ${lines.join('; ')}`)
      void load()
    } catch (e) {
      const message = errText(e)
      if (showing() && overlay?.kind === 'toolchains') overlay = { kind: 'toolchains', box: { ...overlay.box, phase: { kind: 'editing' }, error: message } }
      else flash(message)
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
    else if (a === 'toolchains') void openToolchains(name).then((ok) => ok && changeProject(name, 'row'))
    else if (a === 'refresh') {
      changeProject(name, 'row')
      void refreshSetup(name, null)
    } else if ((a === 'playbook' ? editPlaybook(name) : projectToken(name))) changeProject(name, 'row')
  }

  /** The actions that act on the board's computer: they say it is off instead (`acts_on_board`). */
  const BOARD_ACTIONS = new Set<WebAction['name']>([
    'Open', 'NewTicket', 'NewProject', 'RefreshAgents', 'RemoveProject', 'Toolchains', 'MoveCard', 'Edit', 'EditPlaybook', 'Queue', 'Unqueue', 'EnterSession', 'HandBack', 'ToggleAskBefore', 'OpenPr', 'OpenRepo', 'TokenDialog', 'ClaudeToken', 'Contexts', 'Search',
  ])

  async function perform(a: WebAction) {
    if (BOARD_ACTIONS.has(a.name) && offText !== null) return flash(offText)
    const down = a.dir === 'down'
    switch (a.name) {
      case 'Move':
        if (focus === 'projects') {
          const r = stepLeft(leftWalk, { computer: shown, project: projectFilter, ticket: leftTicket }, down)
          if (r && 'ticket' in r) pickLeftRow(r.computer, r.ticket)
          else if (r) selectBoard(r.computer, r.project)
        }
        else if (focus === 'agents')
          chooseAgent(selectAgent(rows, agentSel, down ? 1 : -1, shown))
        else if (focus === 'drawer')
          document.querySelector('.drawer')?.scrollBy({ top: down ? 80 : -80 })
        else moveCursor(stepCard(groupsFor(projectFilter), cursorId, down))
        break
      case 'Lane':
        moveCursor(stepLane(groupsFor(projectFilter), cursorId, a.dir === 'left' ? 'left' : 'right'))
        break
      case 'Project': {
        // Across computers, in the order of the groups; on the board's computer the first card goes with it.
        const names = leftWalk.filter((r) => !('ticket' in r))
        const key = (c: string, p: string) => `${c}|${p}`
        const next = stepProject(names.map((r) => key(r.computer, r.project)), projectFilter === null ? null : key(shown, projectFilter), down)
        const to = names.find((r) => key(r.computer, r.project) === next)
        if (!to) break
        if (to.computer === shown) changeProject(to.project, 'step')
        else selectBoard(to.computer, to.project)
        break
      }
      case 'Open':
        // The left part: an agent row opens its ticket; a project row shows its board.
        if (focus === 'projects' && leftTicket === null) focus = 'board'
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
      case 'AddComputer':
        addingComputer = true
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
      case 'OpenRepo': {
        const name = projectFilter ?? keyed?.project
        if (!name) return flash(NO_PROJECT)
        const r = repoPage(name, projects)
        if ('why' in r) return flash(r.why)
        window.open(r.url, '_blank', 'noopener,noreferrer')
        flash(`opening ${r.url}...`)
        break
      }
      case 'FocusPart': {
        // A zoomed part is alone on screen.
        if (zoom !== null) break
        const on = (p: Part) => visible(eff, p)
        const to = focusPart(focus, a.dir ?? 'right', { projects: on('projects'), board: on('board'), agents: on('agents'), drawer: on('drawer') })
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
      case 'Hide':
        hidePart(a.part ?? 'drawer')
        break
      case 'Zoom':
        toggleZoom()
        break
      case 'Keys':
        openOverlay({ kind: 'keys' })
        break
      case 'Jump':
        openOverlay({ kind: 'jump' })
        break
      case 'Search':
        // The search field is in the board's title: a hidden board comes back for it.
        if (!narrow && !grid.cells.board) setLayout({ ...layout, zoom: null, hidden: layout.hidden.filter((p) => p !== 'board') })
        await tick()
        searchEl?.focus()
        break
      case 'ClaudeToken':
        openOverlay({ kind: 'claude-token' })
        break
      case 'Contexts':
        openOverlay({ kind: 'contexts' })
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
      case 'Toolchains':
        await openToolchains(projectFilter)
        break
      case 'EditPlaybook':
        editPlaybook(projectFilter)
        break
      case 'EnterSession':
        if (agentSel === null) flash(NO_AGENT)
        else if (keptSession(runner, agentSel) === null) flash(NOT_CONNECTED_YET)
        else {
          // A hidden agents part comes back for its session.
          if (!narrow && !visible(layout, 'agents')) setLayout({ ...layout, hidden: layout.hidden.filter((p) => p !== 'agents') })
          focus = 'agents'
          agentsOpen = true
          inSession = true
        }
        break
      case 'NextTab':
        chooseAgent(nextTab(rows, agentSel, shown))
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
    Toolchains: { name: 'Toolchains' },
    Queue: { name: 'Queue' },
    Unqueue: { name: 'Unqueue' },
    MoveLeft: { name: 'MoveCard', dir: 'left' },
    MoveRight: { name: 'MoveCard', dir: 'right' },
    OpenPr: { name: 'OpenPr' },
    OpenRepo: { name: 'OpenRepo' },
    NextNeedsYou: { name: 'NextNeedsYou' },
    EnterSession: { name: 'EnterSession' },
    HandBack: { name: 'HandBack' },
    AskBefore: { name: 'ToggleAskBefore' },
    TokenDialog: { name: 'TokenDialog' },
    ClaudeToken: { name: 'ClaudeToken' },
    Contexts: { name: 'Contexts' },
    RefreshAgents: { name: 'RefreshAgents' },
    Search: { name: 'Search' },
    Keys: { name: 'Keys' },
    Unzoom: { name: 'Zoom' },
  }

  /** Enter in the jump box: closes it, then goes to the ticket or project or runs the command. */
  function runJump(item: JumpItem) {
    overlay = null
    if (item.kind === 'computer') {
      chooseComputerRow(item.name)
    } else if (item.kind === 'removeComputer') {
      removingComputer = item.name
    } else if (item.kind === 'command' && item.act === 'AddComputer') {
      addingComputer = true
    } else if (item.kind === 'project') {
      changeProject(item.name, 'row')
    } else if (item.kind === 'ticket') {
      const t = ticketById(item.id)
      if (!t || !select(item.id)) return
      cursorId = item.id
      projectFilter = filterAfterSelect(projectFilter, t.project)
      focus = 'board'
    } else if (item.act === 'ProjectToken') {
      projectToken(projectFilter)
    } else if (item.act === 'LayoutReset') {
      setLayout(DEFAULT_LAYOUT)
    } else if ((item.act === 'Hide' || item.act === 'Show') && item.part) {
      hidePart(item.part)
    } else if (item.act === 'Zoom' && item.part) {
      // Rust `JumpCmd::Zoom`: the part gets the focus and the whole page.
      focus = item.part
      setLayout({ ...layout, zoom: item.part })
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
    const next = nextNeedsYouAnywhere(overview, cursorId === null ? null : { computer: shown, ticket: cursorId })
    if (!next) return flash(NOTHING_NEEDS_YOU)
    if (next.computer !== shown) {
      selectBoard(next.computer, summaryOf(next.computer)?.agents.find((a) => a.ticket === next.ticket)?.project ?? null, next.ticket)
      focus = 'board'
      return
    }
    const id = next.ticket
    const t = ticketById(id)
    if (!t || !select(id)) return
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
  /** A loader whose answer is dropped when the board's computer changed (or went off) meanwhile. */
  const forBoard = <T,>(load: () => Promise<T>) => async (): Promise<T> => {
    const gen = boardGen
    const v = await load()
    if (!bf.accepts(boardGen, gen)) throw STALE
    return v
  }
  const fetchList = latestWins(
    forBoard(listTickets),
    (list) => {
      const old = okOf(entries)
      const first = !listed
      listed = true
      entries = list
      error = null
      if (!first) {
        const news = unownedChanges(old, okOf(list), touched, Date.now())
        noteBoardAsked(boardAsked, shown, news)
        pushToasts(news)
      }
      if (pendingTicket !== null) {
        const t = okOf(list).find((x) => x.id === pendingTicket)
        pendingTicket = null
        if (t) {
          cursorId = t.id
          projectFilter = filterAfterSelect(projectFilter, t.project)
        }
      }
    },
    (e) => e !== STALE && (error = e instanceof Error ? e.message : String(e)),
  )
  /** The computer shown is gone: this Mac's first project. */
  function goHome() {
    showBoard(here, firstProjectOf(here), null)
  }

  /**
   * Takes this computer's name from the server (the local entry of the list or of the
   * overview, whichever comes first). What held the placeholder holds the name from now on.
   */
  function learnThis(name: string | undefined) {
    if (name === undefined) return
    const old = thisComputer()
    if (!setThisComputer(name)) return
    here = name
    if (shown === old) shown = name
    computers = computers.map((c) => (c.name === old ? { ...c, name } : c))
    overview = overview.map((s) => (s.name === old ? { ...s, name } : s))
  }

  /** The questions a board toasted already (`noteBoardAsked`): the overview does not toast them again. */
  const boardAsked = new Set<string>()
  /** Takes a new overview: toasts for questions on other computers, the board follows its computer. */
  function applyOverview(next: Summary[]) {
    learnThis(next.find((s) => s.state === 'local')?.name)
    const old = overview
    pushToasts(notToastedAgain(overviewChanges(old, next, shown), boardAsked, next, shown))
    overview = next
    // The computer shown left the list: back to this Mac (the first overview may name none).
    if (next.length > 0 && !next.some((s) => s.name === shown)) goHome()
  }

  // One fetch at a time; a change that comes meanwhile asks for one more.
  let overviewBusy = false
  let overviewAgain = false
  async function fetchOverview() {
    if (overviewBusy) {
      overviewAgain = true
      return
    }
    overviewBusy = true
    try {
      do {
        overviewAgain = false
        try {
          applyOverview(await getOverview())
        } catch {
          // a failed fetch keeps the last overview; the next change asks again
        }
      } while (overviewAgain)
    } finally {
      overviewBusy = false
    }
  }

  // The computers list always comes from this server; a failed fetch keeps the last one.
  const fetchComputers = latestWins(
    listComputers,
    (list) => {
      learnThis(list.find((c) => c.local)?.name)
      computers = list
      // The computer shown was taken off the list: back to this Mac's first project.
      if (leaveShown(list, shown)) goHome()
    },
    () => {},
  )
  // The runner banner is secondary: a failed fetch keeps the last known status.
  const fetchRunner = latestWins(
    forBoard(getRunnerStatus),
    (s) => {
      runner = s
      pushToasts(claudeTokenWarnings(s, claudeWarned))
    },
    () => {},
  )
  // The project list is secondary too: a failed fetch keeps the last known list.
  const fetchProjects = latestWins(
    forBoard(listProjects),
    (list) => {
      projects = list
      boardLoaded = true
      pushToasts(tokenWarnings(list, warned))
    },
    () => {},
  )
  // Usage and cost are secondary: a failed fetch keeps the last known value.
  const fetchUsage = latestWins(
    forBoard(getUsage),
    (u) => (usage = u),
    () => {},
  )
  const fetchCost = latestWins(
    forBoard(getCostToday),
    (c) => (cost = c),
    () => {},
  )
  function refreshUsage() {
    now = Date.now()
    if (boardOff) return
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
    if (boardOff) return Promise.resolve()
    loaded = true
    void fetchRunner()
    void fetchProjects()
    void fetchComputers()
    refreshUsage()
    return fetchList()
  }

  // The page keeps one overview stream for its life; every change fetches the overview again.
  onMount(() =>
    subscribeOverview(() => void fetchOverview(), {
      onStatus: (st) => {
        if (st !== 'connected') void fetchOverview()
      },
    }),
  )

  // The board's own stream follows the computer shown: it restarts when that changes, and
  // stays closed while that computer is off (`go_off`; the selection stays), until it is up
  // again (`bf.followLink`).
  $effect(() => {
    void shown
    void boardOff
    return untrack(() => {
      const before = follow()
      const { follow: f, live } = bf.followLink(before, linkState)
      if (f.gen !== before.gen) clearData()
      applyFollow(f)
      if (!live) return
      loaded = false
      // Every (re)connection triggers a load, the first one included. When the stream
      // never connects (no or bad token, server trouble), load once anyway so the board
      // and its error message still show.
      return subscribe((m) => {
        if (m) selectedId = followMove(selectedId, m)
        load()
      }, {
        onStatus: (st) => {
          stream = st
          if (st !== 'connected' && !loaded) load()
        },
      })
    })
  })
</script>

<svelte:window {onkeydown} onpointerdowncapture={(e) => (pressed = e.target)} />

<main
  bind:this={mainEl}
  class:narrow
  class:wide={!narrow}
  class:resizing={dragging !== null}
  class:agentsopen={narrow && agentsOpen}
  style:--cols={grid.columns}
  style:--rows={grid.rows}
  style:--status-r={grid.statusRow}
  style:--rail-c={grid.cells.projects?.col}
  style:--rail-r={grid.cells.projects?.row}
  style:--board-c={grid.cells.board?.col}
  style:--board-r={grid.cells.board?.row}
  style:--agents-c={grid.cells.agents?.col}
  style:--agents-r={grid.cells.agents?.row}
  style:--det-c={grid.cells.drawer?.col}
  style:--det-r={grid.cells.drawer?.row}
>
  <div class="layout">
    <!-- A click or the browser's focus anywhere in a part selects it. -->
    <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
    <div class="part" data-part="projects" onclick={() => part('projects')} onfocusin={() => focusIn('projects')}>
    <Pane
      class="rail {grid.cells.projects ? '' : 'off'}"
      title={narrow ? '⌂' : 'projects'}
      label="projects"
      focused={focus === 'projects'}
    >
      {#snippet right()}{#if !narrow}<button type="button" class="hk" title="hide the projects part ([)" aria-label="Hide the projects part" onmousedown={keepFocus} onclick={hideClick('projects')}>[</button>{/if}{/snippet}
      <div class="railbody">
        <ProjectList
          {groups}
          {projects}
          board={shown}
          selectedComputer={shown}
          selected={projectFilter}
          ticket={leftTicket}
          onselect={(c, n) => selectBoard(c, n)}
          oncomputer={chooseComputerRow}
          onagent={pickLeftRow}
          onaction={projectAction}
          compact={narrow}
        />
        <div class="grow"></div>
        <Usage reading={usage} {cost} {now} compact={narrow} computer={shown} />
      </div>
    </Pane>
    </div>
    <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
    <div class="part" data-part="board" onclick={() => part('board')} onfocusin={() => focusIn('board')}>
    <Pane
      class="boardpane {overlay?.kind === 'playbook' ? 'tall' : ''} {grid.cells.board ? '' : 'off'}"
      title="board"
      sub={boardTitleParts(shown, projectFilter)?.computer}
      subTail={boardTitleParts(shown, projectFilter)?.project}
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
        />{#if !narrow}<button type="button" class="hk" title="hide the board (-)" aria-label="Hide the board" onmousedown={keepFocus} onclick={hideClick('board')}>-</button>{/if}
      {/snippet}
      <div class="body">
        {#if remote && error}
          <p class="error" role="status">
            {error} Retrying; type <b>computer {here}</b> in the jump box to go back.
          </p>
        {:else if stream === 'unauthorized'}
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
      {#if offText}
        <p class="error" role="status">{offText}</p>
      {:else}
      <Board
        {entries}
        {projects}
        project={projectFilter}
        {runner}
        {search}
        selectedId={cursorId}
        onselect={pick}
        onmove={(t, to) => void move(t, to)}
      />
      {/if}
        </div>
      </div>
    </Pane>
    </div>
    {#if overlay?.kind !== 'playbook' && visible(eff, 'agents')}
        <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
        <div class="part agents-cell" data-part="agents" class:off={!grid.cells.agents} onclick={() => { focus = 'agents'; if (inSession) refocus++ }} onfocusin={() => restoringFocus() || (focus = 'agents')}>
          <Agents
            bind:this={agentsView}
            {rows}
            focused={focus === 'agents'}
            sel={agentSel}
            selComputer={shown}
            {inSession}
            {refocus}
            onselect={(c, id) => chooseAgent(rows.find((r) => r.computer === c && r.ticket === id) ?? null)}
            onenter={() => void perform({ name: 'EnterSession' })}
            onleave={() => void leaveSession()}
            onflash={flash}
            compact={narrow && !agentsOpen}
            onhide={() => hidePart('agents')}
            ontoggle={narrow
              ? toggleAgentsStrip
              : undefined}
          />
        </div>
    {/if}
    <StatusLine
      computer={shown}
      counts={statusLine.counts}
      cost={statusLine.cost}
      flash={flashText}
      warning={claudeTokenWarning(runner)}
      onwarning={() => openOverlay({ kind: 'claude-token' })}
      {search}
      hints={statusHints({ mac, focus, zoom, inSession, project: projectFilter !== null, tokenProject: tokenOnLeft, needs: statusLine.counts.needs > 0, pr: !!keyed?.pr_url })}
      notify={permission === 'default'}
      onnotify={enableNotifications}
      onhint={(a) => void perform(a)}
    />
{#if selected?.kind === 'ok'}
  {#if narrow}<div class="detscrim" role="presentation" onclick={() => confirmDiscard(drawerDirty) && (selectedId = null)}></div>{/if}
  <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
  <div class="part" data-part="drawer" class:off={!narrow && !grid.cells.drawer} onclick={() => part('drawer')} onfocusin={() => focusIn('drawer')}>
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
    onimage={(p) => void openImage(p)}
    bind:dirty={drawerDirty}
    escapeEnabled={zoom === null && !dialogOpen && (overlay === null || overlay.kind === 'playbook')}
    keysOn={answerKeysOn({
      pageKeys: !inSession && overlay === null && !dialogOpen,
      singleKeys,
      detailsShown: narrow || grid.cells.drawer !== null,
    })}
    bind:editFocus
    focused={focus === 'drawer'}
  />
  </div>
{/if}
    {#if !narrow}
      {#each grid.edges as e (e)}
        <div
          class="edge {e}"
          class:dragging={dragging === e}
          role="separator"
          aria-orientation={e === 'board' ? 'horizontal' : 'vertical'}
          aria-label={e === 'left' ? 'Resize the projects part' : e === 'details' ? 'Resize the details part' : 'Resize the board and the agents part'}
          title="drag to resize · double click for the built-in size"
          onpointerdown={(ev) => dragStart(e, ev)}
          onpointermove={(ev) => dragMove(e, ev)}
          onpointerup={() => dragEnd(e)}
          onpointercancel={() => dragEnd(e)}
          ondblclick={() => setLayout(resetEdge(layout, e))}
        ></div>
      {/each}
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
    ctx={{ tickets: okTickets, projects, project: projectFilter, keyed, agentSel, runner, view: narrow ? undefined : { visible: PARTS.filter((p) => visible(eff, p)), zoom, changed: !isDefault(layout) }, computers: computers.map((c) => c.name), computer: remote ? shown : null, off: offText !== null }}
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

{#if overlay?.kind === 'toolchains'}
  <Toolchains
    box={overlay.box}
    onchange={(b) => (overlay = { kind: 'toolchains', box: b })}
    onsave={(ids) => void saveToolchains(ids)}
    onimage={() => overlay?.kind === 'toolchains' && void openImage(overlay.box.project)}
    onclose={() => (overlay = null)}
  />
{/if}

{#if overlay?.kind === 'image'}
  <ImageBox
    box={overlay.box}
    onchange={(b) => (overlay = { kind: 'image', box: b })}
    onconfirm={(answer) => void confirmImageAnswer(answer)}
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

{#if overlay?.kind === 'contexts'}
  <ContextsBox onclose={() => (overlay = null)} onflash={flash} />
{/if}

{#if overlay?.kind === 'claude-token'}
  <div class="scrim" role="presentation" onclick={() => (overlay = null)}></div>
  <div class="dlg narrow">
    <Pane title="claude token" class="dlgp">
      {#snippet right()}esc{/snippet}
      <div class="dlg-body" role="dialog" aria-modal="true" aria-label="Claude token for agents" use:dialogFocus>
        <ClaudeTokenBox status={runner} computer={remote ? shown : null} ondone={() => void fetchRunner()} />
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
    project={defaultProject(projects.map((p) => p.name), projectFilter)}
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

{#if addingComputer}
  <AddComputer
    onclose={() => (addingComputer = false)}
    onsaved={() => void fetchComputers()}
    onshow={async (name) => {
      addingComputer = false
      // The new computer is in the overview before its board is chosen.
      await fetchOverview()
      chooseComputerRow(name)
    }}
  />
{/if}

{#if removingComputer !== null}
  <RemoveComputer
    name={removingComputer}
    onclose={() => (removingComputer = null)}
    onremoved={(name) => {
      removingComputer = null
      flash(`removed computer ${name}`)
      void fetchComputers()
    }}
  />
{/if}

{#if creatingProject}
  <NewProject
    name={newProjectName}
    context={contextOf(projects, projectFilter) ?? 'personal'}
    oncancel={() => (creatingProject = false)}
    computers={offered}
    computer={defaultComputer(offered, shown, here)}
    oncreated={(id, made) => {
      creatingProject = false
      // the new project is shown under the computer it was made on, and selected
      if (made.computer !== shown) showBoard(made.computer, made.project, id)
      else {
        changeProject(made.project, 'row')
        if (id) select(id)
        load()
      }
    }}
  />
{/if}

<style>
  main {
    box-sizing: border-box;
    height: 100vh;
    display: grid;
    grid-template-columns: 232px minmax(0, 1fr);
    grid-template-rows: minmax(0, 1fr) minmax(0, 300px) 20px;
    gap: 12px 4px;
    padding: 10px 6px 2px;
  }
  /* The wide page: the grid and each part's cell come from the layout (lib/layout.ts). */
  main.wide {
    grid-template-columns: var(--cols);
    grid-template-rows: var(--rows);
  }
  main.wide :global(.rail) {
    grid-column: var(--rail-c);
    grid-row: var(--rail-r);
  }
  main.wide :global(.boardpane) {
    grid-column: var(--board-c);
    grid-row: var(--board-r);
  }
  main.wide .part.agents-cell {
    grid-column: var(--agents-c);
    grid-row: var(--agents-r);
  }
  main.wide :global(.drawer) {
    grid-column: var(--det-c);
    grid-row: var(--det-r);
  }
  main.wide :global(.status) {
    grid-row: var(--status-r);
  }
  /* A part that is hidden, or behind the zoomed one. */
  main.wide :global(.pane.off),
  main.wide .part.off {
    display: none;
  }
  main.resizing {
    user-select: none;
  }
  .hk {
    color: var(--faint);
  }
  .hk:hover {
    color: var(--bright);
  }
  .search + .hk {
    margin-left: 1ch;
  }
  /* The edge between two parts: it takes the gap and both borders, and is dragged to resize. */
  .edge {
    position: relative;
    z-index: 1;
    touch-action: none;
  }
  .edge::after {
    content: '';
    position: absolute;
    background: var(--focus);
    border-radius: 1px;
    opacity: 0;
    transition: opacity 0.12s;
  }
  .edge:hover::after,
  .edge.dragging::after {
    opacity: 1;
  }
  .edge.left,
  .edge.details {
    width: 8px;
    cursor: col-resize;
  }
  .edge.left::after,
  .edge.details::after {
    top: 6px;
    bottom: 0;
    left: 3px;
    width: 2px;
  }
  .edge.left {
    grid-column: var(--rail-c);
    grid-row: var(--rail-r);
    justify-self: end;
    margin-right: -6px;
  }
  .edge.details {
    grid-column: var(--det-c);
    grid-row: var(--det-r);
    justify-self: start;
    margin-left: -6px;
  }
  .edge.board {
    grid-column: var(--board-c);
    grid-row: var(--board-r);
    align-self: end;
    height: 8px;
    margin-bottom: -10px;
    cursor: row-resize;
  }
  .edge.board::after {
    left: 0;
    right: 0;
    top: 3px;
    height: 2px;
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
