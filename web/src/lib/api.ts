import { getToken } from './token'
import type { AddedProject, Attachment, CreatedProject, ExistingProject, ImageIn, MessageReply, Mode, NewProject, NewTicket, ProjectEntry, RunnerStatus, SavedEvents, SavedRun, Status, TokenStored, Ticket, TicketEntry, TicketPatch } from './types'

/** An API failure; `status` is the HTTP status. */
export class ApiError extends Error {
  constructor(message: string, readonly status: number) {
    super(message)
  }
}

async function request(path: string, init: RequestInit = {}): Promise<Response> {
  const token = getToken()
  if (!token) throw new Error('No access token. Open the URL printed by `millhouse serve`.')
  const headers = new Headers(init.headers)
  headers.set('Authorization', `Bearer ${token}`)
  const res = await fetch(path, { ...init, headers })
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

async function json<T>(path: string, init: RequestInit = {}): Promise<T> {
  return (await request(path, init)).json() as Promise<T>
}

function post<T>(path: string, body?: unknown): Promise<T> {
  return json<T>(path, {
    method: 'POST',
    headers: body === undefined ? {} : { 'Content-Type': 'application/json' },
    body: body === undefined ? undefined : JSON.stringify(body),
  })
}

const enc = encodeURIComponent
const base = (id: string) => `/api/tickets/${enc(id)}`

export const listTickets = () => json<TicketEntry[]>('/api/tickets')
export const listProjects = () => json<ProjectEntry[]>('/api/projects')
export const createProject = (p: NewProject) => post<CreatedProject>('/api/projects', p)
export const addProject = (p: ExistingProject) => post<AddedProject>('/api/projects/existing', p)
/** Store a project's GitHub token (trimmed); the answer lists the tickets queued. */
export const storeGithubToken = (project: string, token: string) =>
  post<TokenStored>(`/api/projects/${enc(project)}/github-token`, { token: token.trim() })
export const getRunnerStatus = () => json<RunnerStatus>('/api/runner')
export const getTicket = (id: string) => json<Ticket>(base(id))
export const createTicket = (t: NewTicket) => post<Ticket>('/api/tickets', t)
export const patchTicket = (id: string, p: TicketPatch) =>
  json<Ticket>(base(id), {
    method: 'PATCH',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(p),
  })
export const setStatus = (id: string, status: Status, note?: string) =>
  post<Ticket>(`${base(id)}/status`, note === undefined ? { status } : { status, note })
export const queue = (id: string) => post<Ticket>(`${base(id)}/queue`)
export const unqueue = (id: string) => post<Ticket>(`${base(id)}/unqueue`)
export const answerTicket = (id: string, text: string) =>
  post<Ticket>(`${base(id)}/answer`, { text })
export const messageAgent = (id: string, text: string, mode?: Mode, agent?: string, images?: ImageIn[]) =>
  post<MessageReply>(`${base(id)}/message`, {
    text,
    ...(mode ? { mode } : {}),
    ...(agent ? { agent } : {}),
    ...(images && images.length > 0 ? { images } : {}),
  })
/** Hand the steered session back to the pipeline (`/next`). */
export const handBack = (id: string) => post<{ handed_back: 'typed' | 'cleared' }>(`${base(id)}/next`)
/** Switch "ask before each step" for the ticket. */
export const setAskBefore = (id: string, on: boolean) => post<{ ask_before: boolean }>(`${base(id)}/ask-before`, { on })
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
