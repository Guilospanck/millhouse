export type Status = 'backlog' | 'queued' | 'working' | 'needs_you' | 'in_review' | 'blocked' | 'done'
export type Priority = 'urgent' | 'high' | 'normal' | 'low'
export type Context = 'personal' | 'work'

export interface Attachment {
  name: string
  media_type: string
  size: number
  added_by: string
  added_at: string
}

export interface HistoryEntry {
  at: string
  actor: string
  text: string
}

/** A question an agent stopped to ask the owner; set while the status is needs_you. */
export interface Question {
  text: string
  choices: string[]
  step: string
  asked_at: string
}

/** Hand-edited files may lack title, project and context. */
export interface Ticket {
  id: string
  title: string | null
  project: string | null
  context: Context | null
  tags: string[]
  priority: Priority
  status: Status
  created_at: string
  attachments: Attachment[]
  history: HistoryEntry[]
  description: string
  pr_url?: string
  question?: Question
}

export interface OkEntry {
  kind: 'ok'
  ticket: Ticket
  problems: string[]
}

export interface BrokenEntry {
  kind: 'broken'
  id: string
  error: string
}

export type TicketEntry = OkEntry | BrokenEntry

export interface NewTicket {
  title: string
  project: string
  context: Context
  tags?: string[]
  description?: string
  priority?: Priority
}

export interface TicketPatch {
  title?: string
  project?: string
  context?: Context
  tags?: string[]
  description?: string
  priority?: Priority
}

export interface RunnerStep {
  id: string
  step: string
  index: number
  total: number
  attempt: number
  spent_usd?: number
  waiting_until?: string | null
}

export interface RunnerStatus {
  running: boolean
  reason: string | null
  tickets?: RunnerStep[]
  paused?: { context: string; until: string }[]
}
