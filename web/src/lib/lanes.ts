import { safePrUrl } from './board'
import { blockedText } from './token-box'
import type { RunnerStep, Status, Ticket } from './types'

/** Lane widths as flex weights (from the A1 frame). */
export const LANE_WEIGHT: Record<Status, number> = {
  backlog: 1,
  queued: 1,
  working: 2.1,
  needs_you: 3.4,
  in_review: 1.9,
  blocked: 1,
  done: 1,
}

/**
 * The weights to lay lanes out with. Needs you is wide only while it has cards; when empty its
 * room goes to working. Only that empty or not-empty difference counts, so lanes never jump
 * while cards move between non-empty lanes.
 */
export function laneWeights(counts: Record<Status, number>): Record<Status, number> {
  if (counts.needs_you === 0) return { ...LANE_WEIGHT, needs_you: 1, working: LANE_WEIGHT.working + 2.4 }
  return { ...LANE_WEIGHT }
}

export type Tone = 'needs' | 'work' | 'review' | 'done' | 'fail' | 'faint' | 'text'

/** The lane header colour and the card's left bar. */
export const LANE_TONE: Record<Status, Tone> = {
  backlog: 'text',
  queued: 'text',
  working: 'work',
  needs_you: 'needs',
  in_review: 'review',
  blocked: 'fail',
  done: 'done',
}

/** The pull request number of a safe pull request link. */
export function prNumber(url?: string): number | null {
  const safe = safePrUrl(url)
  const m = safe ? /\/pull\/(\d+)/.exec(safe) : null
  return m ? Number(m[1]) : null
}

export interface CardState {
  glyph: string
  text: string
  tone: Tone
  spin: boolean
}

const firstLine = (s: string) => s.split('\n')[0]

/** The state line of a card, as the terminal app's `state_line` says it. */
export function cardState(t: Ticket, entry: RunnerStep | null): CardState {
  const s = (glyph: string, text: string, tone: Tone, spin = false): CardState => ({ glyph, text, tone, spin })
  switch (t.status) {
    case 'needs_you':
      return s('◉', (t.question && firstLine(t.question.text)) || 'needs you', 'needs')
    case 'blocked': {
      const why = firstLine(blockedText(t.history))
      const mark = t.blocked_kind === 'github_token' ? '🔑 token ' : t.blocked_kind === 'toolchain_image' ? '🧰 image ' : ''
      return s('✕', `${mark}${why}`, 'fail')
    }
    case 'working': {
      const wait = entry?.waiting_until || entry?.waiting
      if (wait) return s('◌', wait, 'faint')
      if (entry) return s('●', `${entry.step} ${entry.index}/${entry.total}`, 'work', true)
      return s('●', 'working', 'work')
    }
    case 'queued':
      return s('◌', entry?.waiting || 'any free computer', 'faint')
    case 'in_review': {
      const n = prNumber(t.pr_url)
      return s('◆', n === null ? 'in review' : `PR #${n}`, 'review')
    }
    case 'done':
      return s('✓', 'done', 'done')
    default:
      return s('·', 'backlog', 'faint')
  }
}

/** The meta line: id, tags, and the PR unless the state line already shows it. */
export function cardMeta(t: Ticket): string {
  const n = prNumber(t.pr_url)
  return [t.id, ...t.tags.map((x) => `#${x}`), ...(n !== null && t.status !== 'in_review' ? [`PR #${n}`] : [])].join(' ')
}
