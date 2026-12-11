import { describe, expect, it } from 'vitest'
import {
  brokenEntries,
  confirmDiscard,
  extensionFor,
  flagLabel,
  formFromTicket,
  nextStatusChoice,
  formPatch,
  groupByStatus,
  isDuplicateNameError,
  mergeForm,
  parseTags,
  pastedName,
  runnerBanner,
  stepLine,
  stepTitle,
  safePrUrl,
  shouldConfirmDiscard,
  STATUSES,
  uploadWithRetry,
  withSuffix,
} from './board'
import type { Priority, Status, Ticket, TicketEntry } from './types'

function ok(id: string, status: Status, priority: Priority): TicketEntry {
  return {
    kind: 'ok',
    problems: [],
    ticket: {
      id,
      title: id,
      project: 'p',
      tags: [],
      priority,
      status,
      created_at: '2026-01-01T00:00:00Z',
      attachments: [],
      history: [],
      description: '',
    },
  }
}

describe('board', () => {
  it('groups_by_status_in_priority_order', () => {
    const g = groupByStatus([
      ok('a', 'backlog', 'low'),
      ok('b', 'backlog', 'urgent'),
      ok('c', 'backlog', 'normal'),
      ok('d', 'backlog', 'high'),
      ok('e', 'done', 'normal'),
    ])
    expect(STATUSES).toEqual(['backlog', 'queued', 'working', 'needs_you', 'in_review', 'blocked', 'done'])
    expect(g.backlog.map((t) => t.id)).toEqual(['b', 'd', 'c', 'a'])
    expect(g.done.map((t) => t.id)).toEqual(['e'])
    expect(g.queued).toEqual([])
  })

  it('broken_entries_are_separated', () => {
    const entries: TicketEntry[] = [
      ok('a', 'backlog', 'normal'),
      { kind: 'broken', id: 'x', error: 'bad toml' },
    ]
    expect(brokenEntries(entries)).toEqual([{ kind: 'broken', id: 'x', error: 'bad toml' }])
    const g = groupByStatus(entries)
    expect(Object.values(g).flat().map((t) => t.id)).toEqual(['a'])
  })

  it('ties_break_by_id', () => {
    const g = groupByStatus([
      ok('t-3', 'working', 'high'),
      ok('t-1', 'working', 'high'),
      ok('t-2', 'working', 'high'),
    ])
    expect(g.working.map((t) => t.id)).toEqual(['t-1', 't-2', 't-3'])
  })
})

describe('parseTags', () => {
  it('trims, drops empties, dedupes and keeps order', () => {
    expect(parseTags(' b, a ,,b,  c ,a, ')).toEqual(['b', 'a', 'c'])
    expect(parseTags('')).toEqual([])
    expect(parseTags(' , ')).toEqual([])
  })
})

describe('confirmDiscard', () => {
  it('only asks when there are unsaved changes', () => {
    expect(shouldConfirmDiscard(true)).toBe(true)
    expect(shouldConfirmDiscard(false)).toBe(false)
  })
  it('closes silently when clean, otherwise follows the answer', () => {
    const asked: string[] = []
    const yes = (m: string) => (asked.push(m), true)
    const no = (m: string) => (asked.push(m), false)
    expect(confirmDiscard(false, no)).toBe(true)
    expect(asked).toEqual([])
    expect(confirmDiscard(true, no)).toBe(false)
    expect(confirmDiscard(true, yes)).toBe(true)
    expect(asked).toEqual(['Discard unsaved changes?', 'Discard unsaved changes?'])
  })
})

function ticket(over: Partial<Ticket> = {}): Ticket {
  return {
    id: 'T-0001',
    title: 'title',
    project: 'p',
    tags: ['a'],
    priority: 'normal',
    status: 'backlog',
    created_at: '2026-01-01T00:00:00Z',
    attachments: [],
    history: [],
    description: 'desc',
    ...over,
  }
}

describe('flagLabel', () => {
  it('says a ticket needs a project when its project is not registered', () => {
    expect(flagLabel(['needs a project: no project named "x"'])).toBe('needs a project')
    expect(flagLabel(['missing title', 'needs a project: no project named "x"'])).toBe('needs a project')
    expect(flagLabel(['missing project'])).toBe('needs fields')
  })
})

describe('drawer form', () => {
  it('sends only the fields the user changed from the baseline', () => {
    const base = formFromTicket(ticket())
    expect(formPatch(base, base)).toEqual({})
    const form = { ...base, title: 'new', tags: 'a, b' }
    expect(formPatch(form, base)).toEqual({ title: 'new', tags: ['a', 'b'] })
    // Re-spaced tags are no change; a ticket has no context to send.
    expect(formPatch({ ...base, tags: ' a ,' }, base)).toEqual({})
    const flagged = formFromTicket(ticket({ project: null, title: null }))
    expect(flagged.title).toBe('')
    expect(formPatch(flagged, flagged)).toEqual({})
    expect(formPatch({ ...flagged, project: 'web' }, flagged)).toEqual({ project: 'web' })
    expect('context' in flagged).toBe(false)
  })

  it('a form filled straight from a ticket has no edits, even for a hand-edited one', () => {
    // The drawer starts its fields from the same value as its baseline and relies on this.
    for (const t of [ticket(), ticket({ title: null, project: null })]) {
      const initial = formFromTicket(t)
      expect(formPatch({ ...initial }, initial)).toEqual({})
    }
  })

  it('a reload refreshes untouched fields and keeps edited ones', () => {
    const base = formFromTicket(ticket())
    const form = { ...base, title: 'mine' }
    // The agent changed priority and description meanwhile.
    const next = ticket({ priority: 'urgent', description: 'agent text' })
    const m = mergeForm(form, base, next)
    expect(m.form).toEqual({ ...formFromTicket(next), title: 'mine' })
    expect(m.baseline).toEqual(formFromTicket(next))
    // Save now sends only the title: the agent's changes are not reverted.
    expect(formPatch(m.form, m.baseline)).toEqual({ title: 'mine' })
  })

  it('an edit equal to the new server value is no longer an edit', () => {
    const base = formFromTicket(ticket())
    const m = mergeForm({ ...base, priority: 'high' }, base, ticket({ priority: 'high' }))
    expect(formPatch(m.form, m.baseline)).toEqual({})
  })
})

describe('attachment names', () => {
  it('names pasted files by time with an extension from the media type', () => {
    const at = new Date(Date.UTC(2026, 10, 13, 9, 5, 7, 42))
    expect(pastedName('image/png', at)).toBe('pasted-20261113-090507-042.png')
    expect(pastedName('image/jpeg', at)).toBe('pasted-20261113-090507-042.jpg')
    expect(pastedName('', at)).toBe('pasted-20261113-090507-042.bin')
    expect(pastedName('application/x-weird', at)).toBe('pasted-20261113-090507-042.bin')
    expect(extensionFor('text/plain')).toBe('txt')
    expect(extensionFor('IMAGE/PNG; charset=x')).toBe('png')
  })

  it('puts the numeric suffix before the extension', () => {
    expect(withSuffix('a.png', 1)).toBe('a-1.png')
    expect(withSuffix('a.tar.gz', 2)).toBe('a.tar-2.gz')
    expect(withSuffix('README', 1)).toBe('README-1')
  })

  it('recognises the duplicate-name error', () => {
    expect(isDuplicateNameError('T-0001 already has an attachment named "a.png"')).toBe(true)
    expect(isDuplicateNameError('T-0001 already has a file named "a.png"')).toBe(true)
    expect(isDuplicateNameError('attachment too large')).toBe(false)
  })

  it('retries once with a suffix on a duplicate name, otherwise rethrows', async () => {
    const tried: string[] = []
    const dupOnce = async (name: string) => {
      tried.push(name)
      if (tried.length === 1) throw new Error('T-0001 already has an attachment named "a.png"')
      return name
    }
    expect(await uploadWithRetry(dupOnce, 'a.png')).toBe('a-1.png')
    expect(tried).toEqual(['a.png', 'a-1.png'])

    const always = async (name: string) => {
      tried.push(name)
      throw new Error('T-0001 already has an attachment named "x"')
    }
    tried.length = 0
    await expect(uploadWithRetry(always, 'b.txt')).rejects.toThrow('already has')
    expect(tried).toEqual(['b.txt', 'b-1.txt'])

    tried.length = 0
    const other = async (name: string) => {
      tried.push(name)
      throw new Error('attachment too large')
    }
    await expect(uploadWithRetry(other, 'c')).rejects.toThrow('too large')
    expect(tried).toEqual(['c'])
  })
})

describe('runner banner', () => {
  it('runner_banner_text', () => {
    expect(runnerBanner({ running: false, reason: 'osh is down' })).toBe(
      'Runner off: osh is down — run: millhouse setup',
    )
    expect(runnerBanner({ running: false, reason: null })).toBe(
      'Runner off: unknown — run: millhouse setup',
    )
    expect(runnerBanner({ running: true, reason: null })).toBeNull()
    expect(runnerBanner(null)).toBeNull()
  })
})

describe('safePrUrl', () => {
  it('keeps https links only', () => {
    expect(safePrUrl('https://github.com/a/b/pull/1')).toBe('https://github.com/a/b/pull/1')
    expect(safePrUrl('javascript:alert(1)')).toBeNull()
    expect(safePrUrl('http://x.test')).toBeNull()
    expect(safePrUrl(' https://x.test')).toBeNull()
    expect(safePrUrl('')).toBeNull()
    expect(safePrUrl(undefined)).toBeNull()
  })
})

describe('runnerBanner pauses', () => {
  it('runnerBanner shows pauses', () => {
    const a = new Date(2026, 10, 20, 9, 30)
    const b = new Date(2026, 10, 20, 23, 0)
    expect(
      runnerBanner({
        running: true,
        reason: null,
        paused: [
          { context: 'work', until: a.toISOString() },
          { context: 'home', until: b.toISOString() },
        ],
      }),
    ).toBe(
      'Claude usage limit reached (work); paused until 09:30; Claude usage limit reached (home); paused until 23:00',
    )
  })
})

describe('stepTitle', () => {
  it('notes the estimate when the line shows spend', () => {
    expect(stepTitle('agent · 2/3 · ~$1.23')).toBe('Claude usage is an estimate')
  })
  it('has no tooltip without spend', () => {
    expect(stepTitle('agent · 2/3')).toBeUndefined()
    expect(stepTitle('waiting for Claude limit until 07:05')).toBeUndefined()
    expect(stepTitle(null)).toBeUndefined()
  })
})

describe('stepLine', () => {
  const status = {
    running: true,
    reason: null,
    tickets: [
      { id: 'a', step: 'cargo test', index: 6, total: 7, attempt: 2 },
      { id: 'b', step: 'agent', index: 2, total: 3, attempt: 1 },
    ],
  }
  it('stepLine formats index, total and try', () => {
    expect(stepLine(status, 'a')).toBe('cargo test · 6/7 · try 2')
  })
  it('stepLine hides try 1', () => {
    expect(stepLine(status, 'b')).toBe('agent · 2/3')
  })
  it('stepLine shows spend', () => {
    const st = {
      running: true,
      reason: null,
      tickets: [{ id: 'a', step: 'agent', index: 2, total: 3, attempt: 1, spent_usd: 1.234 }],
    }
    expect(stepLine(st, 'a')).toBe('agent · 2/3 · ~$1.23')
  })
  it('stepLine shows waiting', () => {
    const until = new Date(2026, 10, 20, 7, 5)
    const st = {
      running: true,
      reason: null,
      tickets: [
        {
          id: 'a',
          step: 'agent',
          index: 2,
          total: 3,
          attempt: 1,
          spent_usd: 1,
          waiting_until: until.toISOString(),
        },
      ],
    }
    expect(stepLine(st, 'a')).toBe('waiting for Claude limit until 07:05')
  })
  it('stepLine null when absent', () => {
    expect(stepLine(status, 'zzz')).toBeNull()
    expect(stepLine(null, 'a')).toBeNull()
    expect(stepLine({ running: true, reason: null }, 'a')).toBeNull()
  })
})

describe('nextStatusChoice', () => {
  it('keeps a picked status over a reload that changed nothing, follows a real change', () => {
    const prev = { id: 'a/T-1', status: 'backlog' as const }
    expect(nextStatusChoice(prev, { id: 'a/T-1', status: 'backlog' }, 'queued')).toBe('queued')
    expect(nextStatusChoice(prev, { id: 'a/T-1', status: 'in_review' }, 'queued')).toBe('in_review')
    expect(nextStatusChoice(prev, { id: 'a/T-2', status: 'backlog' }, 'queued')).toBe('backlog')
  })
})
