import { describe, expect, it } from 'vitest'
import rust from '../../../src/tui/view/bottom.rs?raw'
import type { Part } from './board-nav'
import { BINDINGS } from './keymap'
import { claudeTokenWarning, overviewCounts, statusCounts, statusHints, type HintScreen } from './status-line'
import type { Status, Summary, Ticket } from './types'
import { setThisComputer } from './computer'

/** This computer's name, as the server builds it. */
const HERE = 'this - ann/Darwin'
setThisComputer(HERE)

const t = (status: Status) => ({ id: status, status, created_at: '2026-01-01T00:00:00Z' }) as Ticket
const keys = (s: Partial<HintScreen> & { focus: Part }) => statusHints({ mac: true, ...s }).map((h) => h.keys)
const line = (s: Partial<HintScreen> & { focus: Part }) =>
  statusHints({ mac: true, ...s })
    .map((h) => `${h.keys} ${h.text}`)
    .join(' ')

describe('statusHints: the bottom line follows the selected part, as in the terminal app', () => {
  it('the projects part', () => {
    expect(line({ focus: 'projects' })).toBe('n next needs you ⌘K jump J/K project N new project C add computer e playbook z zoom ? keys')
    expect(keys({ focus: 'projects', project: true })).toEqual(['n', '⌘K', 'J/K', 'N', 'D', 'T', 'C', 'e', 'z', '?'])
    expect(keys({ focus: 'projects', project: true, tokenProject: true })).toEqual(['n', '⌘K', 'J/K', 'N', 'D', 'T', 'C', 'e', 't', 'z', '?'])
  })
  it('the board', () => {
    expect(line({ focus: 'board' })).toBe('n next needs you ⌘K jump H/L move card Q queue N new ticket enter open z zoom ? keys')
  })
  it('the details part', () => {
    expect(line({ focus: 'drawer' })).toBe('n next needs you ⌘K jump o open PR e edit z zoom ? keys')
  })
  it('the agents part, and in a session only the key that leaves it', () => {
    expect(line({ focus: 'agents' })).toBe('n next needs you ⌘K jump enter/i go in o open PR p hand back a ask before each step z zoom ? keys')
    expect(line({ focus: 'agents', inSession: true })).toBe('ctrl-] leave the session')
    expect(line({ focus: 'agents', zoom: 'agents', inSession: true })).toBe('ctrl-] leave the session')
  })
  it('zoomed: the part keys, then the way back', () => {
    expect(line({ focus: 'board', zoom: 'board' })).toBe('H/L move card Q queue N new ticket enter open z/esc unzoom ? keys')
    expect(keys({ focus: 'projects', zoom: 'projects', project: true })).toEqual(['J/K', 'N', 'D', 'T', 'C', 'e', 'z/esc', '?'])
  })
  it('add computer only on the projects part', () => {
    for (const focus of ['board', 'agents', 'drawer'] as Part[]) expect(keys({ focus })).not.toContain('C')
  })
  it('off macOS the jump key is ctrl-K', () => {
    expect(keys({ focus: 'board', mac: false })[1]).toBe('ctrl-K')
  })
  it("every pair is one of the terminal app's, with its words", () => {
    const parts: Part[] = ['projects', 'board', 'agents', 'drawer']
    for (const focus of parts)
      for (const s of [{ focus }, { focus, zoom: focus }, { focus, project: true, tokenProject: true }])
        for (const h of statusHints({ mac: true, ...s })) expect(rust, `${h.keys} ${h.text}`).toContain(`("${h.keys}", "${h.text}")`)
  })
  it('every clickable hint is a real binding', () => {
    const parts: Part[] = ['projects', 'board', 'agents', 'drawer']
    for (const mac of [true, false])
      for (const focus of parts)
        for (const s of [{ focus }, { focus, zoom: focus }, { focus, inSession: true, project: true, tokenProject: true }])
          for (const h of statusHints({ mac, ...s })) {
            if (!h.action) continue
            expect(BINDINGS.some((b) => b.key === h.key && b.action.name === h.action!.name), `${h.keys}`).toBe(true)
          }
  })
})

describe('statusCounts', () => {
  it('counts needs you and working', () => {
    expect(statusCounts([t('needs_you'), t('needs_you'), t('working'), t('done')])).toEqual({ needs: 2, working: 1 })
    expect(statusCounts([])).toEqual({ needs: 0, working: 0 })
  })
})

describe('overviewCounts', () => {
  it('sums computers that answered', () => {
    // The same numbers as the_bottom_line_counts_across_computers (src/tui/view/bottom.rs).
    const mk = (name: string, state: Summary['state'], needs: number, working: number, cost: number): Summary => ({
      name,
      state,
      projects: [{ name: 'p', needs_you: needs, working, blocked: 0 }],
      agents: [],
      cost_today_usd: cost,
    })
    const c = overviewCounts([mk(HERE, 'local', 1, 2, 1), mk('mini', 'connected', 2, 1, 0.5), mk('box', 'off', 0, 0, 9)])
    expect(c).toEqual({ needs: 3, working: 3, today: 1.5 })
    expect(overviewCounts([])).toEqual({ needs: 0, working: 0, today: 0 })
  })
})

describe('claudeTokenWarning: the bottom line warns of a bad Claude token until it is ok (claude_token_warning)', () => {
  const st = (state: 'ok' | 'bad' | 'unknown') => ({
    running: true,
    reason: null,
    claude_tokens: { 'claude-code': { state, checked_at: null, reason: 'r' } },
  })
  it('only for bad', () => {
    expect(claudeTokenWarning(null)).toBeNull()
    expect(claudeTokenWarning({ running: true, reason: null })).toBeNull()
    expect(claudeTokenWarning(st('ok'))).toBeNull()
    expect(claudeTokenWarning(st('unknown'))).toBeNull()
    expect(claudeTokenWarning(st('bad'))).toBe('⚠ Claude token · A')
  })
  it('from bad until ok: an unknown recheck keeps it (warn)', () => {
    expect(claudeTokenWarning({ ...st('unknown'), claude_tokens: { 'claude-code': { state: 'unknown', checked_at: null, reason: 'r', warn: true } } })).toBe('⚠ Claude token · A')
    expect(claudeTokenWarning({ ...st('ok'), claude_tokens: { 'claude-code': { state: 'ok', checked_at: null, reason: 'r', warn: false } } })).toBeNull()
  })
  it('the same words as the terminal app', () => {
    expect(rust).toContain('"⚠ Claude token · A"')
  })
})

describe('statusHints: keys that have nothing to act on are not offered', () => {
  it('n needs a ticket that needs you, o a pull request', () => {
    expect(keys({ focus: 'board' })).toContain('n')
    expect(keys({ focus: 'board', needs: false })).not.toContain('n')
    expect(keys({ focus: 'drawer' })).toContain('o')
    expect(keys({ focus: 'drawer', pr: false })).not.toContain('o')
    expect(keys({ focus: 'agents', pr: false })).not.toContain('o')
    expect(keys({ focus: 'agents', zoom: 'agents', pr: true })).toContain('o')
  })
})
