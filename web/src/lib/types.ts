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

/** One event of a step, as the server sends it (see src/live.rs). All text is untrusted. */
export type LiveEvent =
  | { kind: 'tool'; seq: number; id: string; parent: string | null; tool: string; summary: string; diff?: { lines: { added: boolean; text: string }[]; more: number }; todos?: { text: string; status: string }[]; to?: string; description?: string }
  | { kind: 'tool_result'; seq: number; for: string; parent: string | null; ok: boolean; head: string; lines: number; agent_id?: string }
  | { kind: 'text'; seq: number; parent: string | null; text: string }
  | { kind: 'output'; seq: number; stream: string; text: string }
  | { kind: 'end'; seq: number; turns: number | null; cost_usd: number | null; outcome: string; duration_ms?: number }
  | { kind: 'note'; seq: number; text: string }
  | { kind: 'user'; seq: number; text: string; at?: string; to?: { agent: string; name: string } }
  | { kind: 'step'; index: number; total: number; name: string; attempt: number; job: string | null; claude: boolean; first_line: 'prompt' | 'owner' }
  | { kind: 'waiting'; why: string }

/** One saved step in a run (a run's `run.json`). */
export interface SavedStep {
  index: number
  name: string
  attempt: number
  job: string
  file: string
  bytes: number
  turns: number | null
  cost_usd: number | null
  outcome: string | null
}

export interface SavedRun {
  started: string
  steps: SavedStep[]
}

export interface SavedEvents {
  events: LiveEvent[]
  next: number | null
}

export type StatusCounts = Record<Status, number>

export interface ProjectEntry {
  name: string
  registered: boolean
  context: Context | null
  repo_url: string | null
  description: string | null
  counts: StatusCounts
  problem?: string
}

export interface NewProject {
  name: string
  context: Context
  description: string
  visibility?: 'private' | 'public'
}

export interface ExistingProject {
  name: string
  context: Context
  repo_url?: string
  description?: string
}

export interface CreatedProject {
  project: ProjectEntry
  repo_url: string
  ticket_id: string
  clone_command: string
}

export interface AddedProject {
  project: ProjectEntry
  note?: string
}
