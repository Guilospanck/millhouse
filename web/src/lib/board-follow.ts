/**
 * What the page keeps of the board while it follows a computer (`reset_board`, `go_off` and
 * `clear_board` of src/tui/state.rs): pure steps over the selection, so the decisions can be
 * tested without the page. App.svelte holds the real state and applies each result.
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
}

/** The board's computer went off: its data goes, the project and cursor stay (`go_off`), the agent and its session do not. */
export function goOff(f: Follow): Follow {
  return { ...f, agentSel: null, inSession: false, gen: f.gen + 1, loaded: false }
}

/** Another computer's board is shown: nothing of the old one stays (`reset_board`). */
export function showBoard(f: Follow, computer: string, project: string | null, ticket: string | null): Follow {
  return { ...f, computer, project, cursor: null, drawer: null, agentSel: null, inSession: false, gen: f.gen + 1, loaded: false, pending: ticket }
}

/** A click on a computer's header: the computer already shown keeps its project (`choose_computer`). */
export function chooseComputerRow(f: Follow, name: string, firstProject: string | null): Follow {
  if (name === f.computer) return f.project === null ? { ...f, project: firstProject } : f
  return showBoard(f, name, firstProject, null)
}

/** Whether an answer asked at `gen` still belongs to the board shown. */
export const accepts = (current: number, asked: number): boolean => current === asked

/** The board's data arrived (asked at `gen`): dropped when the board changed meanwhile. */
export function loadedBoard(f: Follow, gen: number): Follow {
  return accepts(f.gen, gen) ? { ...f, loaded: true } : f
}
