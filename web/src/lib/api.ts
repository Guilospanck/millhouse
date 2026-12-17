import { apiPath, currentComputer, thisComputer } from './computer'
import { ticketPath } from './ids'
import { touch } from './own'
import { getToken } from './token'
import type { AddedComputer, AddedProject, ComputerEntry, NewComputer, Attachment, ContextsInfo, ContextView, CostToday, CreatedProject, ExistingProject, ImageConfirmed, ImageIn, ImagePreview, MessageReply, Mode, NewProject, NewTicket, PlaybookView, ProjectEntry, RemovalPreview, Removed, RunnerStatus, SandboxSync, SavedEvents, SavedRun, Status, Summary, TokenStored, Ticket, TicketEntry, TicketPatch, TicketPlan, TokenHealth, ToolchainsInfo, ToolchainsSet, UsageReading } from './types'

/** An API failure; `status` is the HTTP status. */
export class ApiError extends Error {
  constructor(message: string, readonly status: number) {
    super(message)
  }
}

/** The computer a call goes to when it is not the one shown: this computer's name is `null` (no proxy). */
function target(computer: string): string | null {
  return computer === thisComputer() ? null : computer
}

async function request(path: string, init: RequestInit = {}, computer?: string | null): Promise<Response> {
  const token = getToken()
  if (!token) throw new Error('No access token. Open the URL printed by `millhouse serve`.')
  const headers = new Headers(init.headers)
  headers.set('Authorization', `Bearer ${token}`)
  const res = await fetch(apiPath(path, computer), { ...init, headers })
  if (!res.ok) {
    let message = `${res.status} ${res.statusText}`.trim()
    try {
      const body = await res.json()
      if (body && typeof body.error === 'string') message = body.error
    } catch {
      // body was not JSON; keep the status line
    }
    throw new ApiError(message, res.status)
  }
  return res
}

async function json<T>(path: string, init: RequestInit = {}, computer?: string | null): Promise<T> {
  return (await request(path, init, computer)).json() as Promise<T>
}

function post<T>(path: string, body?: unknown, computer?: string | null): Promise<T> {
  return json<T>(
    path,
    {
      method: 'POST',
      headers: body === undefined ? {} : { 'Content-Type': 'application/json' },
      body: body === undefined ? undefined : JSON.stringify(body),
    },
    computer,
  )
}

const enc = encodeURIComponent
const base = ticketPath

export const listTickets = () => json<TicketEntry[]>('/api/tickets')
export const listProjects = () => json<ProjectEntry[]>('/api/projects')
/** The contexts of `computer` (for the new project form); with none named, of the one shown. */
export const getContexts = (computer?: string) => json<ContextsInfo>('/api/contexts', {}, computer === undefined ? undefined : target(computer))
/** Write `[contexts.<name>]` into `computer`'s config (the one shown when none is named); the server uses it at once. */
export const addContext = (name: string, repo_url_template: string, computer?: string) =>
  post<{ name: string; repo_url_template: string }>('/api/contexts', { name, repo_url_template }, computer === undefined ? undefined : target(computer))
/** One context: its settings, the projects using it and its table's text. */
export const getContext = (name: string) => json<ContextView>(`/api/contexts/${enc(name)}`)
/** Replace the context's table with `text` (422 carries the check's reason). */
export const putContext = (name: string, text: string) =>
  json<ContextView>(`/api/contexts/${enc(name)}`, {
    method: 'PUT',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ text }),
  })
/** Set one setting of the context (422 carries the check's reason); null removes it. */
export const putContextField = (name: string, field: string, value: string | string[] | number | null) =>
  json<ContextView>(`/api/contexts/${enc(name)}/field`, {
    method: 'PUT',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ field, value }),
  })
/** Remove the context's table (the server refuses while a project uses it). */
export const deleteContext = (name: string) =>
  json<{ removed: string }>(`/api/contexts/${enc(name)}`, { method: 'DELETE' })
/** Make a project on `computer` (the one shown when none is named), through this server's proxy. */
export const createProject = (p: NewProject, computer?: string) =>
  post<CreatedProject>('/api/projects', p, computer === undefined ? undefined : target(computer))
export const addProject = (p: ExistingProject, computer?: string) =>
  post<AddedProject>('/api/projects/existing', p, computer === undefined ? undefined : target(computer))
/** Store a project's GitHub token (trimmed); the answer lists the tickets queued. */
export const storeGithubToken = (project: string, token: string) =>
  post<TokenStored>(`/api/projects/${enc(project)}/github-token`, { token: token.trim() })
/**
 * Store a pasted Claude token on this Mac's server, which pre-checks it (refused: 422, could
 * not tell: 424, nothing stored either way), hands it to osh and checks it. `unchecked` skips
 * the pre-check (the owner's "store anyway"). Never through the board proxy: another
 * computer's token is pasted on that computer.
 */
export async function storeClaudeToken(provider: string, token: string, unchecked = false): Promise<TokenHealth> {
  if (currentComputer() !== null) throw new ApiError('a Claude token is pasted on its own computer', 0)
  return post<TokenHealth>('/api/claude-token', { provider, token: token.trim(), unchecked })
}
/** Check the agents' Claude token now, on the computer shown. */
export const checkClaudeToken = (provider: string) => post<TokenHealth>('/api/claude-token/check', { provider })
export const removalPreview = (name: string) =>
  json<RemovalPreview>(`/api/projects/${enc(name)}/removal`)
/** Remove a project; `code` is the preview's `confirm_code`. */
export const removeProject = (name: string, code: string) =>
  json<Removed>(`/api/projects/${enc(name)}`, {
    method: 'DELETE',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ confirm: name, code }),
  })
/** A project's toolchains with their states, and the catalog. */
export const getToolchains = (name: string) => json<ToolchainsInfo>(`/api/projects/${enc(name)}/toolchains`)
/** Set a project's toolchains; the answer says what changes and when. */
export const putToolchains = (name: string, toolchains: string[]) =>
  json<ToolchainsSet>(`/api/projects/${enc(name)}/toolchains`, {
    method: 'PUT',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ toolchains }),
  })
/** What building a project's new sandbox image does, with a confirm code (osh checks the Dockerfile first). */
export const getImagePreview = (name: string) => json<ImagePreview>(`/api/projects/${enc(name)}/image`)
/** The owner's answer in the image box, confirmed with the preview's code. */
export const confirmImage = (name: string, code: string, answer: string) =>
  json<ImageConfirmed>(`/api/projects/${enc(name)}/image`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ code, answer }),
  })
export const refreshAgentSetup = (name: string) =>
  post<SandboxSync[]>(`/api/projects/${enc(name)}/agent-setup`)
export const getPlaybook = (name: string) =>
  json<PlaybookView>(`/api/projects/${enc(name)}/playbook`)
export const putPlaybook = (name: string, text: string) =>
  json<PlaybookView>(`/api/projects/${enc(name)}/playbook`, {
    method: 'PUT',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ text }),
  })
export const getRunnerStatus = () => json<RunnerStatus>('/api/runner')
export const createTicket = (t: NewTicket) => post<Ticket>('/api/tickets', t)
export const patchTicket = (id: string, p: TicketPatch) =>
  json<Ticket>(base(id), {
    method: 'PATCH',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(p),
  })
export const setStatus = (id: string, status: Status, note?: string) => {
  touch(id)
  return post<Ticket>(`${base(id)}/status`, note === undefined ? { status } : { status, note })
}
export const queue = (id: string) => {
  touch(id)
  return post<Ticket>(`${base(id)}/queue`)
}
export const unqueue = (id: string) => {
  touch(id)
  return post<Ticket>(`${base(id)}/unqueue`)
}
export const answerTicket = (id: string, text: string) => {
  touch(id)
  return post<Ticket>(`${base(id)}/answer`, { text })
}
export const messageAgent = (id: string, text: string, mode?: Mode, agent?: string, images?: ImageIn[]) =>
  post<MessageReply>(`${base(id)}/message`, {
    text,
    ...(mode ? { mode } : {}),
    ...(agent ? { agent } : {}),
    ...(images && images.length > 0 ? { images } : {}),
  })
/** Hand the steered session back to the pipeline (`/next`). */
export const handBack = (id: string) => {
  touch(id)
  return post<{ handed_back: 'typed' | 'cleared' }>(`${base(id)}/next`)
}
/** Switch "ask before each step" for the ticket. */
export const setAskBefore = (id: string, on: boolean) => {
  touch(id)
  return post<{ ask_before: boolean }>(`${base(id)}/ask-before`, { on })
}
/** The playbook steps and limits a ticket's run would use. */
export const getPlan = (id: string) => json<TicketPlan>(`${base(id)}/plan`)
/** The latest usage reading; `{}` when there is none. */
export const getUsage = () => json<Partial<UsageReading>>('/api/usage')
export const getCostToday = () => json<CostToday>('/api/cost/today')
/** Paste an image into the ticket's session pane; the answer holds the saved path. */
export const paneImage = (id: string, image: ImageIn) =>
  post<{ path: string }>(`${base(id)}/pane-image`, { image })
export const addComment = (id: string, text: string) =>
  post<Ticket>(`${base(id)}/comments`, { text })

export const uploadAttachment = (id: string, file: File, name = file.name): Promise<Attachment> =>
  json<Attachment>(`${base(id)}/attachments?name=${enc(name)}`, {
    method: 'POST',
    headers: { 'Content-Type': file.type || 'application/octet-stream' },
    body: file,
  })

export async function deleteAttachment(id: string, name: string): Promise<void> {
  await request(`${base(id)}/attachments/${enc(name)}`, { method: 'DELETE' })
}

export async function fetchAttachment(id: string, name: string): Promise<Blob> {
  return (await request(`${base(id)}/attachments/${enc(name)}`)).blob()
}

export const listRuns = (id: string) => json<SavedRun[]>(`${base(id)}/runs`)
export const readSavedStep = (id: string, started: string, file: string, after = 0) =>
  json<SavedEvents>(`${base(id)}/runs/${enc(started)}/${enc(file)}?after=${after}`)

/** Ask for a one-time websocket path to the ticket's agent session. */
export async function openTerminal(id: string, size: { cols: number; rows: number }): Promise<string> {
  const reply = await post<{ path: string }>(`${base(id)}/terminal`, size)
  return reply.path
}

/** This server's computers: this Mac first, then those of `computers.toml` with their link state. */
export const listComputers = () => json<ComputerEntry[]>('/api/computers')
/** Check a computer over ssh, then save it (when the check passed, or `anyway`). */
export const addComputer = (c: NewComputer) => post<AddedComputer>('/api/computers', c)
export const removeComputer = (name: string) =>
  json<{ removed: string }>(`/api/computers/${enc(name)}`, { method: 'DELETE' })

/** Every computer's summary, from this Mac's server (never relayed). */
export const getOverview = () => json<Summary[]>('/api/overview')
