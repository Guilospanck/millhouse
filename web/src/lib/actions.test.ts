import { describe, expect, it } from 'vitest'
import { askBeforeText, handBackText, NO_PR, prOpening, repoPage, runMove } from './actions'
import type { Status, Ticket } from './types'

const ticket = (status: Status) => ({ id: 'p/T-1', status }) as Ticket

function fake(failUnqueue?: Error) {
  const calls: string[] = []
  return {
    calls,
    api: {
      queue: async (id: string) => void calls.push(`queue:${id}`) as never,
      unqueue: async (id: string) => {
        calls.push(`unqueue:${id}`)
        if (failUnqueue) throw failUnqueue
      },
      setStatus: async (id: string, status: Status) => void calls.push(`status:${status}`) as never,
    },
  }
}

describe('actions', () => {
  it('runMove runs the calls in order and stops at the first error', async () => {
    const ok = fake()
    expect(await runMove(ticket('queued'), 'done', ok.api)).toBeNull()
    expect(ok.calls).toEqual(['unqueue:p/T-1', 'status:done'])

    const bad = fake(new Error('nope\u0007'))
    expect(await runMove(ticket('queued'), 'done', bad.api)).toBe('nope')
    expect(bad.calls).toEqual(['unqueue:p/T-1'])
  })

  it('flash texts', () => {
    expect(handBackText('typed')).toBe('handed back: /next typed')
    expect(handBackText('cleared')).toBe('handed back: the next step starts when the agent stops')
    expect(askBeforeText(true)).toBe('ask before each step: on')
    expect(askBeforeText(false)).toBe('ask before each step: off')
    expect(prOpening('https://github.com/o/r/pull/42')).toBe('opening PR #42...')
    expect(NO_PR('p/T-1')).toBe('p/T-1 has no pull request')
  })
})

describe('repoPage', () => {
  it('is the page of any provider, and nothing that is no page', () => {
    const list = [{ name: 'a', repo_page: 'https://gitlab.com/t/a' }, { name: 'b' }, { name: 'c', repo_page: 'javascript:alert(1)' }]
    expect(repoPage('a', list)).toEqual({ url: 'https://gitlab.com/t/a' })
    for (const n of ['b', 'c', 'x']) expect(repoPage(n, list)).toEqual({ why: `no repository page is known for ${n}` })
  })
})
