// The image box's rules: what building a project's new sandbox image does, from the server's
// preview, and the owner's answer. Mirrors src/tui/image_box.rs: the same lines, keys (each
// answer's own, `i` shows or hides the details, j/k scroll, escape closes), work lines and project line. `d` only arms the
// delete (the box opens by itself, so a key meant for the board can land here): the
// sandbox's name is typed and enter sends it; escape goes back to the answers.
import { clean } from './project-actions'
import { highlight } from './dockerfile'
import type { DockerClass } from './dockerfile'
import { cleanLines, oneLine } from './rich'
import type { ImageConfirmed, ImagePreview, ImageWork, ProjectEntry, Ticket } from './types'

/** The `kind` of a ticket block for a toolchain that needs a new image. */
export const IMAGE_KIND = 'toolchain_image'

export interface Choice {
  answer: string
  key: string
  steps: string[]
  /** One or two short lines on what the answer does (the server's); empty from an older server, then the steps stand in. */
  blurb: string[]
  keeps: string[]
  loses: string[]
  refused: string | null
}

/** How a piece of the box's text is drawn. */
export type Sty = 'text' | 'bright' | 'faint' | 'failed' | 'keyword' | 'str'

export interface Seg {
  sty: Sty
  text: string
}

/** One line of the box: its pieces (the indent is the first) and the column wrapped rows start at. */
export interface BoxLine {
  segs: Seg[]
  hang: number
}

/** The line as plain text. */
export const plain = (l: BoxLine): string => l.segs.map((s) => s.text).join('')

/** The answer that deletes the sandbox: armed first, then confirmed by its typed name. */
export const DELETE_ANSWER = 'delete and recreate'

/** The most characters the typed sandbox name holds. */
export const MAX_TYPED = 100

export type Phase =
  | { kind: 'choosing' }
  | { kind: 'armed'; typed: string; wrong: boolean }
  | { kind: 'sending'; answer: string }
  | { kind: 'sent'; lines: string[] }

export interface ImageBox {
  project: string
  sandbox: string
  sandboxExists: boolean
  needs: string[]
  tag: string
  base: string
  built: boolean
  dockerfile: string[]
  /** The decision in plain words (the server's); null from an older server. */
  summary: string | null
  verify: string[]
  notes: string[]
  problem: string | null
  choices: Choice[]
  code: string
  work: string | null
  /** The work stopped on an error (its line is drawn in the failed colour). */
  workFailed: boolean
  /** `i` opened the details. */
  details: boolean
  scroll: number
  phase: Phase
  error: string | null
}

export type Out = { kind: 'none' } | { kind: 'close' } | { kind: 'confirm'; answer: string }

const strs = (v: unknown): string[] => (Array.isArray(v) ? v.filter((x) => typeof x === 'string').map(clean) : [])

/** The answer's label on a button or a key line. */
export function label(answer: string): string {
  switch (answer) {
    case 'build':
      return 'Build'
    case 'build and move':
      return 'Build and move'
    case 'delete and recreate':
      return 'Delete and recreate'
    case 'run without it':
      return 'Run without it'
    default:
      return '?'
  }
}

/** The sandbox's image work as one line. */
export function workLine(w: ImageWork): string | null {
  const image = clean(w.image ?? '')
  let what: string
  switch (w.step) {
    case 'build':
      what = `building the image ${image}`
      break
    case 'park':
      what = "stopping the sandbox's agents and closing its sessions"
      break
    case 'export':
      what = "archiving the sandbox's home on this computer"
      break
    case 'delete':
      what = 'deleting the sandbox'
      break
    case 'recreate':
      what = `creating the sandbox from ${image}`
      break
    case 'import':
      what = 'unpacking the archive into the new sandbox'
      break
    case 'resume':
      what = 'starting the stopped agents again'
      break
    case 'write':
      what = `writing ${image} into the project files`
      break
    case 'requeue':
      what = 'queuing the tickets that waited for it'
      break
    case 'done':
      what = `done: the sandbox's projects have the image ${image}`
      break
    default:
      return null
  }
  if (typeof w.error === 'string') return `stopped while ${what}: ${cleanLines(w.error)}`
  return w.running ? `${what}…` : what
}

/** What the server's answer to a confirm says happens now. */
export function sentLines(v: ImageConfirmed): string[] {
  if (v.done) {
    const out: string[] = []
    for (const g of v.ignored ?? []) out.push(`${strs(g.ids).join(', ')} left out of ${clean(g.project ?? '')} (T adds it back)`)
    const q = strs(v.queued)
    if (q.length > 0) out.push(`queued again: ${q.join(', ')}`)
    if (out.length === 0) out.push('nothing to change')
    return out
  }
  const image = clean(v.image ?? '')
  const answer = clean(v.answer ?? '')
  if (answer === 'build and move') {
    const sandbox = clean(v.sandbox ?? '')
    return [
      `started: ${answer}`,
      `${sandbox}'s agents stop, its home moves into ${sandbox} made again from ${image}, then they go on where they were; the project shows each step`,
    ]
  }
  return [
    `started: ${answer}`,
    `${image} is being made; the project shows each step, and the waiting tickets are queued once it is written`,
  ]
}

/** Whether `t` waits for a new image. */
export const waitsForImage = (t: Ticket): boolean => t.status === 'blocked' && t.blocked_kind === IMAGE_KIND

/** The hint on a row of its own under `⚠ needs an image`: each part, and whether it is a key (bold
 * bright; the rest is normal text). */
export const NEEDS_IMAGE_HINT: { text: string; key: boolean }[] = [
  { text: 'T', key: true },
  { text: ' then ', key: false },
  { text: 'b', key: true },
  { text: ' builds it', key: false },
]

/** The hint's text, `T then b builds it`. */
export const needsImageHint = (): string => NEEDS_IMAGE_HINT.map((p) => p.text).join('')

/** The line under a project about its image: while it is made, the step; when it stopped, why;
 * else, when a toolchain needs an image (or `waits`: a ticket of it waits for one), `⚠ needs an image`
 * and `hint`: the hint (`NEEDS_IMAGE_HINT`) goes on a row under it. */
export function projectLine(p: ProjectEntry, waits: boolean): { warn: boolean; text: string; hint: boolean } | null {
  const w = p.image_work
  if (w) {
    const line = workLine(w)
    if (line === null) return null
    // one row: a runtime hint is short here, the whole of it shows in the image box
    const short = oneLine(line)
    if (w.running) return { warn: false, text: `🧰 ${short}`, hint: false }
    if (typeof w.error === 'string') return { warn: true, text: `⚠ image ${short}`, hint: false }
  }
  const needs = (p.toolchains ?? []).some((t) => t.state === 'needs_image')
  return needs || waits ? { warn: true, text: '⚠ needs an image', hint: true } : null
}

/** The box for a preview; null when it lacks the project, the code or the Dockerfile. */
export function imageBox(v: ImagePreview): ImageBox | null {
  if (typeof v.project !== 'string' || typeof v.confirm_code !== 'string' || typeof v.dockerfile !== 'string') return null
  const choices: Choice[] = (Array.isArray(v.choices) ? v.choices : [])
    .filter((c) => typeof c.answer === 'string' && typeof c.key === 'string' && c.key.length > 0)
    .map((c) => ({
      answer: clean(c.answer),
      key: c.key[0],
      steps: strs(c.steps),
      blurb: strs(c.blurb),
      keeps: strs(c.keeps),
      loses: strs(c.loses),
      refused: typeof c.refused === 'string' ? clean(c.refused) : null,
    }))
  return {
    project: clean(v.project),
    sandbox: clean(v.sandbox ?? ''),
    sandboxExists: v.sandbox_exists === true,
    needs: (Array.isArray(v.needs) ? v.needs : []).map((n) => `${clean(n.id)}: ${clean(n.why ?? '')}`),
    tag: clean(v.tag ?? ''),
    base: clean(v.base ?? ''),
    built: v.built === true,
    // the lines keep their indent (a continuation line starts with a space)
    dockerfile: v.dockerfile
      .replace(/\n$/, '')
      .split('\n')
      // eslint-disable-next-line no-control-regex
      .map((l) => l.replace(/[\u0000-\u001f\u007f-\u009f]/g, '').trimEnd()),
    summary: typeof v.summary === 'string' && clean(v.summary) !== '' ? clean(v.summary) : null,
    verify: strs(v.verify),
    notes: strs(v.notes),
    problem: typeof v.problem === 'string' ? clean(v.problem) : null,
    choices,
    code: clean(v.confirm_code),
    work: v.work ? workLine(v.work) : null,
    workFailed: typeof v.work?.error === 'string',
    details: false,
    scroll: 0,
    phase: { kind: 'choosing' },
    error: null,
  }
}

/** The key line: each answer's key, then scrolling and closing. */
export function imageHint(b: ImageBox): string {
  if (b.phase.kind === 'armed') {
    return b.sandbox !== '' && b.phase.typed === b.sandbox ? 'enter deletes and recreates · esc goes back' : "type the sandbox's name · esc goes back"
  }
  // an answer the server refused is not offered here: its reason is in the text
  return [...b.choices.filter((c) => c.refused === null).map((c) => `${c.key} ${label(c.answer).toLowerCase()}`), b.details ? 'i hide' : 'i details', 'j/k scroll', 'esc closes'].join(' · ')
}

/** A key in the box. */
export function imageKey(b: ImageBox, key: string): { box: ImageBox; out: Out } {
  const none: Out = { kind: 'none' }
  if (b.phase.kind === 'sending') return { box: b, out: key === 'Escape' ? { kind: 'close' } : none }
  if (b.phase.kind === 'sent') return { box: b, out: { kind: 'close' } }
  if (b.phase.kind === 'armed') return armedKey(b, b.phase, key)
  switch (key) {
    case 'Escape':
      return { box: b, out: { kind: 'close' } }
    case 'i':
      return { box: { ...b, details: !b.details }, out: none }
    case 'ArrowDown':
    case 'j':
      return { box: { ...b, scroll: b.scroll + 1 }, out: none }
    case 'ArrowUp':
    case 'k':
      return { box: { ...b, scroll: Math.max(b.scroll - 1, 0) }, out: none }
  }
  const c = b.choices.find((ch) => ch.key === key)
  if (!c) return { box: b, out: none }
  if (c.refused !== null) return { box: { ...b, error: c.refused }, out: none }
  if (c.answer === DELETE_ANSWER) {
    if (b.sandbox === '') return { box: { ...b, error: 'the preview names no sandbox; esc and b again' }, out: none }
    return { box: { ...b, error: null, phase: { kind: 'armed', typed: '', wrong: false } }, out: none }
  }
  return { box: { ...b, error: null }, out: { kind: 'confirm', answer: c.answer } }
}

/** A key while the delete is armed: typing, backspace, enter (the exact sandbox name sends the
 * delete), escape (back to the answers). */
function armedKey(b: ImageBox, p: { typed: string; wrong: boolean }, key: string): { box: ImageBox; out: Out } {
  const none: Out = { kind: 'none' }
  const armed = (typed: string, wrong: boolean): ImageBox => ({ ...b, phase: { kind: 'armed', typed, wrong } })
  switch (key) {
    case 'Escape':
      return { box: { ...b, phase: { kind: 'choosing' } }, out: none }
    case 'Enter':
      if (b.sandbox !== '' && p.typed === b.sandbox) return { box: b, out: { kind: 'confirm', answer: DELETE_ANSWER } }
      return { box: armed(p.typed, true), out: none }
    case 'Backspace':
      return { box: armed([...p.typed].slice(0, -1).join(''), false), out: none }
  }
  if ([...key].length === 1 && [...p.typed].length < MAX_TYPED) return { box: armed(p.typed + key, false), out: none }
  return { box: b, out: none }
}

/** The web page's text field: the whole typed name at once (only while the delete is armed). */
export function imageTyped(b: ImageBox, typed: string): ImageBox {
  if (b.phase.kind !== 'armed') return b
  return { ...b, phase: { kind: 'armed', typed: [...typed].slice(0, MAX_TYPED).join(''), wrong: false } }
}

/** The lines under the box while the delete is armed: the ask, what is typed, and whether enter
 * was pressed on another name. Empty otherwise. */
export function armedLines(b: ImageBox): string[] {
  if (b.phase.kind !== 'armed') return []
  const v = [`type ${b.sandbox} and enter to delete it:`, `> ${b.phase.typed}`]
  if (b.phase.wrong) v.push(`that is not ${b.sandbox}`)
  return v
}

const line = (indent: number, hang: number, sty: Sty, text: string): BoxLine => ({ segs: [{ sty: 'text', text: ' '.repeat(indent) }, { sty, text }], hang })

const styOf = (c: DockerClass): Sty => (c === 'keyword' ? 'keyword' : c === 'str' ? 'str' : c === 'comment' || c === 'joint' ? 'faint' : 'text')

/** The details `i` shows: image, sandbox, Dockerfile, checks, then each answer's steps and what it keeps. */
function detailLines(b: ImageBox): BoxLine[] {
  const LABEL = 9
  const labelLine = (label: string, value: string): BoxLine => ({
    segs: [{ sty: 'text', text: label.padEnd(LABEL) }, { sty: 'faint', text: value }],
    hang: LABEL,
  })
  const v: BoxLine[] = [line(0, 0, 'text', '')]
  v.push(labelLine('image', `${b.tag} (${b.built ? 'built' : 'not built yet'}), from ${b.base}`))
  v.push(labelLine('sandbox', b.sandboxExists ? `${b.sandbox} exists` : `${b.sandbox} does not exist yet`))
  if (b.verify.length > 0) v.push(labelLine('checks', b.verify.join(' ; ')))
  v.push(line(0, 0, 'text', 'Dockerfile'))
  highlight(b.dockerfile).forEach((parts, i) => {
    const l = b.dockerfile[i]
    const lead = l.length - l.trimStart().length
    v.push({ segs: [{ sty: 'text', text: '    ' }, ...parts.map(([c, text]) => ({ sty: styOf(c), text }))], hang: 4 + lead + 2 })
  })
  for (const c of b.choices) {
    v.push(line(0, 0, 'text', ''))
    v.push(line(0, 0, 'text', `${c.key} ${label(c.answer)}, step by step`))
    c.steps.forEach((s, i) => v.push(line(2, 5, 'faint', `${i + 1}. ${s}`)))
    for (const k of c.keeps) v.push(line(2, 9, 'faint', `keeps: ${k}`))
  }
  return v
}

/** Every line of the box, top to bottom: the decision, each answer with what it does, then the work and,
 * once `i` opened them, the details. */
export function imageBody(b: ImageBox): BoxLine[] {
  const v: BoxLine[] = []
  if (b.summary !== null) v.push(line(0, 0, 'text', b.summary))
  // an older server: what each toolchain needs and why, as it says
  else for (const n of b.needs) v.push(line(0, 2, 'text', `needs ${n}`))
  for (const n of b.notes) v.push(line(0, 6, 'faint', `note: ${n}`))
  if (b.problem !== null) v.push(line(0, 2, 'failed', `osh refused the Dockerfile: ${b.problem}`))
  for (const c of b.choices) {
    v.push(line(0, 0, 'text', ''))
    v.push(line(0, 2, 'bright', `${c.key} ${label(c.answer)}`))
    // an older server: the steps say what happens
    if (c.blurb.length === 0) c.steps.forEach((s, i) => v.push(line(2, 5, 'faint', `${i + 1}. ${s}`)))
    for (const t of c.blurb) v.push(line(2, 2, 'faint', t))
    for (const l of c.loses) v.push(line(2, 2, 'failed', `loses: ${l}`))
    if (c.refused !== null) v.push(line(2, 2, 'failed', c.refused))
  }
  if (b.choices.length === 0 && b.work === null) {
    v.push(line(0, 0, 'text', ''))
    v.push(line(0, 0, 'text', 'no answer is open now'))
  }
  if (b.work !== null) {
    v.push(line(0, 0, 'text', ''))
    v.push(line(0, 0, b.workFailed ? 'failed' : 'text', b.work))
  }
  if (b.details) v.push(...detailLines(b))
  return v
}

/** The box's text as plain lines (the tests' view of `imageBody`). */
export const imageLines = (b: ImageBox): string[] => imageBody(b).map(plain)

/** The ticket (of `shown`: the drawer's, then the cursor's) whose image box opens by itself:
 * once for each ticket that waits for an image, never over another box or in a session. */
export function autoOpenTarget(
  shown: (string | null)[],
  tickets: Ticket[],
  seen: Set<string>,
  boxOpen: boolean,
  inSession: boolean,
): { ticket: string; project: string } | null {
  if (boxOpen || inSession) return null
  for (const id of shown) {
    if (id === null || seen.has(id)) continue
    const t = tickets.find((x) => x.id === id)
    if (t && waitsForImage(t) && t.project) return { ticket: id, project: t.project }
  }
  return null
}
