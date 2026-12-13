import type { LinkState } from './types'

/**
 * What the page keeps of the board while it follows a computer (`reset_board`, `go_off`,
 * `off_text` and `choose` of src/tui/state.rs and src/tui/actions/select.rs): pure steps
 * over the selection. App.svelte holds the real state, asks these for every decision and
 * applies each result, so the tests cover what the page runs.
 */
export interface Follow {
  computer: string
  project: string | null
  cursor: string | null
  drawer: string | null
  agentSel: string | null
  inSession: boolean
  /** Bumped whenever the board's data is cleared; an answer of an older one is dropped. */
  gen: number
  /** The board's data of this computer is in. */
  loaded: boolean
  /** A ticket to select once the board has it. */
  pending: string | null
  /** The board went off and its computer is not up again yet (`App::off`). */
  wentOff: boolean
}

/** The board's computer went off: its data goes, the project and cursor stay (`go_off`), the agent and its session do not. */
export function goOff(f: Follow): Follow {
  return { ...f, agentSel: null, inSession: false, gen: f.gen + 1, loaded: false, wentOff: true }
}

/** Another computer's board is shown: nothing of the old one stays (`reset_board`). */
export function showBoard(f: Follow, computer: string, project: string | null, ticket: string | null): Follow {
  return { ...f, computer, project, cursor: null, drawer: null, agentSel: null, inSession: false, gen: f.gen + 1, loaded: false, pending: ticket, wentOff: false }
}

/**
 * Whether the board is off: its computer is off or its server is not running, or the board
 * went off and the overview has not said `local` or `connected` since (a computer that is
 * connecting again stays off until it is up, as `App::off` does).
 */
export function boardIsOff(state: LinkState | undefined, wentOff: boolean): boolean {
  if (state === 'off' || state === 'not_running') return true
  if (state === 'local' || state === 'connected') return false
  return wentOff
}

/** What the board, and a key that acts on it, says while it is off (`off_text`); null when it is on. */
export function offText(computer: string, state: LinkState | undefined, wentOff: boolean): string | null {
  if (!boardIsOff(state, wentOff)) return null
  switch (state) {
    case 'off':
      return `${computer} is off`
    case 'not_running':
      return `server not running on ${computer}`
    case 'connecting':
    case 'idle':
      return `${computer} is connecting…`
    default:
      return null
  }
}

/**
 * The overview has the board's computer in `state`: going off clears the board (`goOff`,
 * once); while it is off nothing is followed; when it is up again the board follows its
 * computer once more (`live`: its stream opens and the board loads, with the same project
 * and cursor).
 */
export function followLink(f: Follow, state: LinkState | undefined): { follow: Follow; live: boolean } {
  if (boardIsOff(state, f.wentOff)) return { follow: f.wentOff ? f : goOff(f), live: false }
  return { follow: f.wentOff ? { ...f, wentOff: false } : f, live: true }
}

/** What a selection does to the board (`choose`). */
export type Choice =
  | { kind: 'none' }
  | { kind: 'project'; project: string }
  | { kind: 'ticket'; ticket: string }
  | { kind: 'board'; computer: string; project: string | null; ticket: string | null }

/** A project (or a ticket) of any computer is selected: on another computer the board follows. */
export function selectBoard(shown: string, computer: string, project: string | null, ticket: string | null = null): Choice {
  if (computer !== shown) return { kind: 'board', computer, project, ticket }
  if (ticket !== null) return { kind: 'ticket', ticket }
  if (project !== null) return { kind: 'project', project }
  return { kind: 'none' }
}

/** A click on a computer's header: the computer already shown keeps its project (`choose_computer`); another one shows its first project. */
export function chooseComputerRow(shown: string, project: string | null, name: string, firstProject: string | null): Choice {
  if (name !== shown) return selectBoard(shown, name, firstProject)
  if (project === null && firstProject !== null) return { kind: 'project', project: firstProject }
  return { kind: 'none' }
}

/** Whether an answer asked at `gen` still belongs to the board shown. */
export const accepts = (current: number, asked: number): boolean => current === asked
