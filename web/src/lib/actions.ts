// Pure helpers of the key actions, with the terminal app's texts (src/tui/actions.rs).
import { moveCalls } from './moves'
import { clean } from './project-actions'
import type { Status, Ticket } from './types'

export const NO_TICKET_IN_LIVE = 'no ticket in the live part'
export const NO_TOKEN_HERE = 'nothing here needs a GitHub token'

export interface MoveApi {
  queue: (id: string) => Promise<unknown>
  unqueue: (id: string) => Promise<unknown>
  setStatus: (id: string, status: Status) => Promise<unknown>
}

/** Runs the routes of a move in order; null on success, else the error's cleaned message. */
export async function runMove(t: Ticket, to: Status, api: MoveApi): Promise<string | null> {
  try {
    for (const c of moveCalls(t.status, to)) {
      if (c.kind === 'queue') await api.queue(t.id)
      else if (c.kind === 'unqueue') await api.unqueue(t.id)
      else await api.setStatus(t.id, c.status)
    }
    return null
  } catch (e) {
    return clean(e instanceof Error ? e.message : String(e))
  }
}

export const handBackText = (how: 'typed' | 'cleared'): string =>
  how === 'typed' ? 'handed back: /next typed' : 'handed back: the next step starts when the agent stops'

export const askBeforeText = (on: boolean): string => `ask before each step: ${on ? 'on' : 'off'}`

export const prOpening = (url: string): string => `opening PR #${url.split('/').at(-1)}...`

/** What `O` opens for project `name`: its repository's page, or why not. */
export function repoPage(name: string, projects: { name: string; repo_page?: string }[]): { url: string } | { why: string } {
  const url = projects.find((p) => p.name === name)?.repo_page
  return url && /^https?:\/\//.test(url) ? { url } : { why: `no repository page is known for ${name}` }
}

export const NO_PR = (id: string): string => `${id} has no pull request`
