import { describe, expect, it } from 'vitest'
import { afterRemoval, mayReplaceOverlay, confirmRemove, refreshSummary, refreshing, removalProgress, removeBox, REMOVAL_STEPS } from './project-actions'
import type { ProjectEntry } from './types'

describe('project actions', () => {
  it('remove box from a preview', () => {
    const b = removeBox({ project: 'bob', confirm_code: 'c', deletes: ['a\u0007'], keeps: ['k'] })
    expect(b).toMatchObject({ project: 'bob', code: 'c', deletes: ['a'], keeps: ['k'], unfinished: null, typed: '', wrong: false, state: { kind: 'asking' } })
    expect(removeBox({ project: 'bob' })).toBeNull()
    const odd = removeBox({ project: 'bob', confirm_code: 'c', deletes: ['a', 7, null], keeps: [{}, 'k'], unfinished: 5 } as never)
    expect(odd).toMatchObject({ deletes: ['a'], keeps: ['k'], unfinished: null })
  })
  it('confirm needs the exact name', () => {
    const b = removeBox({ project: 'bob', confirm_code: 'c' })!
    expect(confirmRemove({ ...b, typed: 'Bob' })).toMatchObject({ wrong: true })
    expect(confirmRemove({ ...b, typed: 'bob' })).toBe('confirm')
  })
  it('progress marks', () => {
    const e = { name: 'p', removing: { step: 'secret', started_at: 'x' } } as unknown as ProjectEntry
    const p = removalProgress(e)
    expect(p.map((x) => x.mark)).toEqual(['✓', '✓', '…', ' '])
    expect(p.map((x) => x.label)).toEqual(REMOVAL_STEPS.map((s) => s[1]))
    expect(removalProgress(undefined).map((x) => x.mark)).toEqual(['…', ' ', ' ', ' '])
  })
  it('after removal the board moves on', () => {
    expect(afterRemoval(['a', 'b', 'c'], 'b', 'b')).toBe('c')
    expect(afterRemoval(['a', 'b', 'c'], 'c', 'c')).toBe('b')
    expect(afterRemoval(['a'], 'a', 'a')).toBeNull()
    expect(afterRemoval(['a', 'b', 'c'], 'b', 'a')).toBe('a')
  })
  it('refresh summary', () => {
    expect(refreshSummary([])).toEqual({ flash: '0 sandboxes refreshed', failed: null })
    const rows = [{ message: 'synced 3 files' }, { message: 'runner: agent setup: boom' }] as never
    expect(refreshSummary(rows)).toEqual({ flash: 'synced 3 files', failed: 'runner: agent setup: boom' })
    expect(refreshing('bob')).toBe("Refreshing the Claude setup in bob's sandboxes...")
  })
  it('an open playbook with edits is only replaced after asking', () => {
    const no = () => false
    const yes = () => true
    expect(mayReplaceOverlay('keys', true, no)).toBe(true)
    expect(mayReplaceOverlay(null, true, no)).toBe(true)
    expect(mayReplaceOverlay('playbook', false, no)).toBe(true)
    expect(mayReplaceOverlay('playbook', true, no)).toBe(false)
    expect(mayReplaceOverlay('playbook', true, yes)).toBe(true)
  })
})

describe('removeHint', () => {
  it('offers enter only once the project name is typed', async () => {
    const { removeHint } = await import('./project-actions')
    expect(removeHint('bob', '')).toBe("type the project's name · esc cancels")
    expect(removeHint('bob', 'bo')).not.toContain('enter removes')
    expect(removeHint('bob', 'bob')).toBe('enter removes · esc cancels')
  })
})
