export type Status = 'backlog' | 'queued' | 'working' | 'needs_you' | 'in_review' | 'blocked' | 'done'
export type Priority = 'urgent' | 'high' | 'normal' | 'low'
export type Context = 'personal' | 'work'

/** `GET /api/contexts`: the contexts this computer's config has and could add. */
export interface ContextsInfo {
  contexts: string[]
  available: string[]
  config_path: string
  /** The clone URL a new context starts from (the GitHub owner filled in when `gh` knows it). */
  default_template: string
  /** Each context the config has, with its settings and the projects using it. */
  details?: ContextSummary[]
  /** What a change to a context means for work running or yet to run. */
  applies?: string
}

export interface ContextSummary {
  name: string
  repo_url_template: string
  image: string
  providers: string[]
  toolchains: string[]
  stage_max_secs: number | null
  projects: string[]
}

/** `GET /api/contexts/<name>`: the summary and the text of its `[contexts.<name>]` table. */
export interface ContextView extends ContextSummary {
  text: string
  /** False for a context the file writes inline (the table cannot be replaced). */
  editable: boolean
  config_path: string
  applies: string
}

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

/** Hand-edited files may lack title and project. A ticket runs in its project's context. */
export interface Ticket {
  id: string
  title: string | null
  project: string | null
  tags: string[]
  priority: Priority
  status: Status
  created_at: string
  attachments: Attachment[]
  history: HistoryEntry[]
  description: string
  pr_url?: string
  question?: Question
  /** Why a blocked ticket is blocked, when the runner knows (`github_token`). */
  blocked_kind?: string | null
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
  tags?: string[]
  description?: string
  priority?: Priority
}

export interface TicketPatch {
  title?: string
  project?: string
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
  claude?: boolean
  held?: boolean
  waiting?: string | null
}

/** How a message is handled when no Claude step runs. */
export type Mode = 'follow_up' | 'quick'

/** A message the owner left for a ticket that no run can take yet. */
export interface QueuedMessage {
  text: string
  /** A sub-agent id the message is for. */
  target: string | null
  queued_at: string
  /** The images it carries: their names and sizes (the runner keeps the files). */
  images?: { file: string; name: string; media_type: string; bytes: number }[]
}

/** An image sent with a message, as the server takes it. */
export interface ImageIn {
  name: string
  media_type: string
  /** The file, base64. */
  data: string
}

/** A ticket's chat, as the runner shows it (`chat` of the runner status, by ticket id). */
export interface Chat {
  /** Whether a Claude session is kept to follow up. */
  session: boolean
  /** The kept Claude session's id; left out when no session is kept. */
  session_id?: string
  queued: QueuedMessage[]
  /** A follow-up run or a message to type to the session, about to start. */
  start: Mode | null
}

/** The answer to a message: what happened to it. */
export type MessageReply = { status: 'sent' | 'queued' | 'started' | 'held' }

/** A Claude provider's token health, as the runner's last check found it. */
export interface TokenHealth {
  state: 'ok' | 'bad' | 'unknown'
  checked_at: string | null
  reason: string
  /** Warned of: from a bad result until an ok one (missing from an older server). */
  warn?: boolean
}

export interface RunnerStatus {
  running: boolean
  reason: string | null
  tickets?: RunnerStep[]
  paused?: { context: string; until: string }[]
  chat?: Record<string, Chat>
  /** Per Claude provider (the agents' login). */
  claude_tokens?: Record<string, TokenHealth>
}

/** One event of a step, as the server sends it (see src/live.rs). All text is untrusted. */
export type LiveEvent =
  | { kind: 'tool'; seq: number; id: string; parent: string | null; tool: string; summary: string; diff?: { lines: { added: boolean; text: string }[]; more: number }; todos?: { text: string; status: string }[]; to?: string; description?: string }
  | { kind: 'tool_result'; seq: number; for: string; parent: string | null; ok: boolean; head: string; lines: number; agent_id?: string }
  | { kind: 'text'; seq: number; parent: string | null; text: string }
  | { kind: 'output'; seq: number; stream: string; text: string }
  | { kind: 'end'; seq: number; turns: number | null; cost_usd: number | null; outcome: string; duration_ms?: number }
  | { kind: 'note'; seq: number; text: string }
  | { kind: 'user'; seq: number; text: string; at?: string; to?: { agent: string; name: string }; images?: { name: string; bytes: number }[] }
  | { kind: 'step'; index: number; total: number; name: string; attempt: number; job: string | null; claude: boolean; first_line: 'prompt' | 'owner'; steering?: boolean; held?: boolean; ready?: string | null }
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
  /** Null only for a project file that cannot be read (see `problem`). */
  context: Context | null
  repo_url: string | null
  /** The web page of that repository, whatever git provider it is on. */
  repo_page?: string
  description: string | null
  counts: StatusCounts
  problem?: string
  /** Where to make the repo's GitHub token, and its days left (null: unknown). */
  github_token?: { link: string; days_left: number | null }
  /** Set while a removal of the project runs or did not finish. */
  removing?: { step: RemovalStepName; error?: string; started_at: string }
  /** The project's toolchains with their state. */
  toolchains?: ToolchainView[]
  /** The project's own image, set by the image flow. */
  image?: string
  /** The context's image, which a project `image` hides. */
  context_image?: string
  /** The image flow's work on the project's sandbox: running, or how it ended. */
  image_work?: ImageWork | null
}

export type ImageStep = 'build' | 'park' | 'export' | 'delete' | 'recreate' | 'import' | 'write' | 'resume' | 'requeue' | 'done'

export interface ImageWork {
  sandbox: string
  answer: string
  image: string
  step: ImageStep
  running: boolean
  error?: string
}

export interface ImageChoice {
  answer: string
  key: string
  steps: string[]
  /** One or two short lines on what the answer does; absent from an older server. */
  blurb?: string[]
  keeps: string[]
  loses: string[]
  refused?: string
}

/** `GET /api/projects/{name}/image`: what building the project's sandbox image does. */
export interface ImagePreview {
  project: string
  sandbox: string
  sandbox_exists: boolean
  projects?: string[]
  needs: { id: string; why: string }[]
  /** The decision in plain words; empty or absent from an older server (or for a need without plain words). */
  summary?: string
  image: string
  tag: string
  base: string
  built: boolean
  dockerfile: string
  verify: string[]
  current_image?: string
  up_to_date?: boolean
  notes: string[]
  problem?: string
  answers: string[]
  choices: ImageChoice[]
  waiting: string[]
  confirm_code: string
  work?: ImageWork
}

/** `POST /api/projects/{name}/image`: started (build, delete and recreate) or done (run without it). */
export interface ImageConfirmed {
  answer?: string
  sandbox?: string
  image?: string
  started?: boolean
  done?: boolean
  ignored?: { project: string; ids: string[] }[]
  queued?: string[]
}

export type ToolchainState = 'ready' | 'home' | 'needs_image' | 'suggested' | 'unknown'

export interface ToolchainView {
  id: string
  source: 'detected' | 'owner'
  found_in?: string[]
  state: ToolchainState
}

export interface CatalogRow {
  id: string
  label: string
  install: 'home' | 'image'
  markers: string[]
}

/** `GET /api/projects/{name}/toolchains`. */
export interface ToolchainsInfo {
  project: string
  toolchains: ToolchainView[]
  catalog: CatalogRow[]
  image?: string
  context_image?: string
  /** Advice: image builds need Docker or Podman and none answers. */
  runtime_note?: string
}

/** `PUT /api/projects/{name}/toolchains`: what the change does and when. */
export interface ToolchainsSet extends ToolchainsInfo {
  added: string[]
  removed: string[]
  next_run: string[]
  needs_image: string[]
}

export type RemovalStepName = 'stop_runs' | 'sandbox' | 'secret' | 'files'

export interface NewProject {
  name: string
  context: Context
  description: string
  visibility?: 'private' | 'public'
  toolchains?: string[]
}

export interface ExistingProject {
  name: string
  context: Context
  repo_url?: string
  description?: string
  toolchains?: string[]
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

/** The answer to storing a GitHub token. */
export interface TokenStored {
  queued: string[]
  not_queued: { id: string; error: string }[]
}

export interface UsageWindow {
  name: string
  utilization: number
  resets?: string
}

export interface UsageReading {
  windows: UsageWindow[]
  read_at: string
}

export interface CostToday {
  total_usd: number
  /** Spend per hour of the day (UTC), 24 values. */
  hours: number[]
}

export interface PlanStep {
  name: string
  kind: 'run' | 'instruction' | 'skill'
}

export interface TicketPlan {
  files: string[]
  steps: PlanStep[]
  run_max_usd: number | null
  attempts: number
}

/** What removing a project would do (`GET /api/projects/{name}/removal`). */
export interface RemovalPreview {
  project: string
  context: Context
  tickets: number
  running: number
  sandbox: string
  confirm_code: string
  repo_url?: string
  deletes: string[]
  keeps: string[]
  unfinished?: string
}

export interface Removed {
  project: string
  done: string[]
}

export interface SandboxSync {
  sandbox: string
  context: string
  message: string
}

export interface PlaybookView {
  exists: boolean
  text: string
  steps: string | null
  error: string | null
}

/** A computer of `GET /api/computers`: this Mac first (with its run slots), then those of `computers.toml`. */
export interface ComputerEntry {
  name: string
  local: boolean
  /** This Mac only. */
  max_concurrent?: number
  in_use?: number
  seen?: string
  /** This Mac only: `computers.toml` could not be read. */
  computers_error?: string
  /** The others: the ssh target, and the server's link to it. */
  ssh?: string
  state?: 'connected' | 'connecting' | 'error' | 'idle'
  error?: string
}

/** One line of the check a computer goes through before it is added. */
export interface CheckStep {
  what: string
  /** null: not tried, an earlier step failed. */
  ok: boolean | null
  text: string
}

export interface Check {
  ok: boolean
  steps: CheckStep[]
  advice: string | null
}

/** The answer of `POST /api/computers`. */
export interface AddedComputer {
  name: string
  saved: boolean
  check: Check
}

/** The fields of the add computer form. */
export interface NewComputer {
  name: string
  ssh: string
  millhouse?: string
  osh?: string
  claude?: string
  anyway?: boolean
}

/** How this Mac reaches a computer now (`LinkState` of src/computers/overview.rs). */
export type LinkState = 'local' | 'connected' | 'connecting' | 'idle' | 'off' | 'not_running'

export interface ProjectSummary {
  name: string
  needs_you: number
  working: number
  blocked: number
  token_blocked?: boolean
  removing?: boolean
  /** Its image line (`⚠ needs an image`, the image work). */
  image?: { warn: boolean; text: string }
  /** No GitHub token is stored for its repository. */
  token_missing?: boolean
  /** `⚠ token expires in N days`, when 7 days or fewer are left. */
  token_warn?: string
  /** Its context (`personal`, `work`). */
  context?: string
}

/** One ticket an agent works on, waits on the owner for, or keeps a session of. */
export interface AgentSummary {
  ticket: string
  project: string
  title: string
  status: Status
  /** When its question was asked, else when the ticket was created (RFC 3339). */
  since: string
  step?: string | null
  index?: number | null
  total?: number | null
  attempt?: number | null
  claude?: boolean
  has_session?: boolean
}

/** What `/api/overview` says of one computer. */
export interface Summary {
  name: string
  state: LinkState
  why?: string
  seen?: string
  projects: ProjectSummary[]
  agents: AgentSummary[]
  cost_today_usd?: number
  /** The Claude providers whose token its runner found not accepted. */
  claude_token_bad?: string[]
}
