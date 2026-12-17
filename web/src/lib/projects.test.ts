import { describe, expect, it } from 'vitest'
import {
  contextOf,
  existingProjectBody,
  filterByProject,
  newProjectBody,
  projectMarks,
  togglePick,
  toolchainsText,
  TOOLCHAINS_NONE_EXISTING,
  TOOLCHAINS_NONE_NEW,
  unknownProject,
} from './projects'
import type { ProjectEntry, StatusCounts, TicketEntry } from './types'

const zero: StatusCounts = { backlog: 0, queued: 0, working: 0, needs_you: 0, in_review: 0, blocked: 0, done: 0 }

function t(id: string, project: string | null): TicketEntry {
  return {
    kind: 'ok',
    problems: [],
    ticket: {
      id, title: id, project, tags: [], priority: 'normal', status: 'backlog',
      created_at: '2026-01-01T00:00:00Z', attachments: [], history: [], description: '',
    },
  }
}
const broken: TicketEntry = { kind: 'broken', id: 'x', error: 'bad' }

describe('projects', () => {
  it('filterByProject matches the exact name only', () => {
    const entries = [t('1', 'foo'), t('2', 'Foo'), t('3', 'bar'), broken]
    expect(filterByProject(entries, 'foo')).toEqual([entries[0]])
    expect(filterByProject(entries, null)).toEqual(entries)
  })
  it('contextOf gives the context of the named project', () => {
    const p = (name: string, context: ProjectEntry['context']): ProjectEntry => ({
      name, context, repo_url: null, description: null, counts: zero,
    })
    const list = [p('a', 'work'), p('b', null)]
    expect(contextOf(list, 'a')).toBe('work')
    expect(contextOf(list, 'b')).toBeNull()
    expect(contextOf(list, 'A')).toBeNull()
    expect(contextOf(list, null)).toBeNull()
  })
  it('unknownProject refuses a name no project has, ignoring case', () => {
    const names = ['web', 'Api']
    expect(unknownProject('web', names)).toBeNull()
    expect(unknownProject(' API ', names)).toBeNull()
    expect(unknownProject('nope', names)).toBe('no project named "nope"; add it first')
    // Nothing typed yet, or no list to check against: the server decides.
    expect(unknownProject('  ', names)).toBeNull()
    expect(unknownProject('nope', [])).toBeNull()
  })
  it('newProjectBody sets visibility public only when checked', () => {
    const f = { name: ' a ', context: 'work' as const, description: 'd', isPublic: false }
    expect(newProjectBody(f)).toEqual({ name: 'a', context: 'work', description: 'd' })
    expect(newProjectBody({ ...f, isPublic: true }).visibility).toBe('public')
  })
  it('both bodies carry the toolchains only when some were given', () => {
    const f = { name: 'a', context: 'work' as const, description: 'd', isPublic: false, repoUrl: '' }
    expect(newProjectBody({ ...f, toolchains: [] })).not.toHaveProperty('toolchains')
    expect(newProjectBody({ ...f, toolchains: ['go', 'zig'] }).toolchains).toEqual(['go', 'zig'])
    expect(existingProjectBody({ ...f, toolchains: ['go'] }).toolchains).toEqual(['go'])
    expect(existingProjectBody(f)).not.toHaveProperty('toolchains')
  })
  it('existingProjectBody leaves blank repo_url and description out', () => {
    const f = { name: 'a', context: 'work' as const, repoUrl: '  ', description: '' }
    expect(existingProjectBody(f)).toEqual({ name: 'a', context: 'work' })
    expect(existingProjectBody({ ...f, repoUrl: ' https://x/y ', description: ' d ' })).toEqual({
      name: 'a', context: 'work', repo_url: 'https://x/y', description: ' d ',
    })
  })
})

describe('projectMarks', () => {
  it('lists needs you, working and blocked, leaving zeros out', () => {
    expect(projectMarks({ ...zero, needs_you: 1, blocked: 1 })).toEqual([
      { glyph: '◉', n: 1, tone: 'needs' },
      { glyph: '✕', n: 1, tone: 'fail' },
    ])
    expect(projectMarks(zero)).toEqual([])
  })
})

import rustForms from '../../../src/tui/forms.rs?raw'
import { needsTemplate, templateError, templateHelp } from './projects'
import type { ContextsInfo } from './types'

describe('contexts in the new project form', () => {
  const info: ContextsInfo = {
    contexts: ['personal'],
    available: ['work'],
    config_path: '/h/config.toml',
    default_template: 'https://github.com/me/{project}.git',
  }

  it('asks for a clone URL only for a context the config lacks', () => {
    expect(needsTemplate(info, 'work')).toBe(true)
    expect(needsTemplate(info, 'personal')).toBe(false)
    expect(needsTemplate(null, 'work')).toBe(false)
  })

  it('says what the terminal app says', () => {
    expect(templateHelp('work', '/h/config.toml')).toBe(
      "work is not in this computer's config: saving adds [contexts.work] to /h/config.toml",
    )
    expect(rustForms).toContain("{context} is not in this computer's config: saving adds [contexts.{context}] to {config_path}")
  })

  it('checks the URL as the server does', () => {
    expect(templateError('https://github.com/me/{project}.git')).toBeNull()
    expect(templateError('git@github.com:me/{project}.git')).toBeNull()
    expect(templateError('')).toContain('empty')
    expect(templateError('https://github.com/me/repo.git')).toContain('{project}')
    expect(templateError('https://github.com/me/{project}/{project}')).toContain('{project}')
    expect(templateError('https://github.com/<owner>/{project}.git')).toContain('<owner>')
    expect(templateError('ftp://x/{project}')).toContain('clone URL')
  })
})

import { defaultProject } from './projects'
describe('defaultProject', () => {
  it('starts on the shown project, else the only one, else empty', () => {
    expect(defaultProject(['a', 'b'], 'b')).toBe('b')
    expect(defaultProject(['a'], null)).toBe('a')
    expect(defaultProject(['a', 'b'], null)).toBe('')
    expect(defaultProject([], null)).toBe('')
  })
})

describe('new project toolchains', () => {
  const all = ['go', 'zig', 'node']
  it('the line shows the picks, or what none means for a new and an existing repository', () => {
    expect(toolchainsText(['go', 'node'], false)).toBe('go, node')
    expect(toolchainsText([], false)).toBe(TOOLCHAINS_NONE_NEW)
    expect(toolchainsText([], true)).toBe(TOOLCHAINS_NONE_EXISTING)
  })
  it('toggling adds and removes an id, in catalog order', () => {
    expect(togglePick(['node'], 'go', all)).toEqual(['go', 'node'])
    expect(togglePick(['go', 'node'], 'go', all)).toEqual(['node'])
  })
  it('the picked list goes in the body', () => {
    const f = { name: 'a', context: 'personal' as const, description: 'd', isPublic: false, repoUrl: 'u' }
    expect(newProjectBody({ ...f, toolchains: togglePick([], 'zig', all) }).toolchains).toEqual(['zig'])
  })
})

import { defaultComputer, reachableComputers } from './projects'
import type { Summary } from './types'

describe('the new project form computer', () => {
  const sum = (name: string, state: Summary['state']): Summary => ({ name, state, projects: [], agents: [] })
  const here = 'this - me/Darwin'
  const overview = [sum(here, 'local'), sum('mini', 'connected'), sum('off', 'off'), sum('down', 'not_running'), sum('slow', 'connecting'), sum('idle', 'idle')]

  it('offers only the computers reachable now, this one first', () => {
    expect(reachableComputers(overview, here)).toEqual([here, 'mini', 'idle'])
    expect(reachableComputers([], here)).toEqual([here])
    expect(reachableComputers([sum('mini', 'connected')], here)).toEqual([here, 'mini'])
  })

  it('starts on the computer of the selection, else on this one', () => {
    const offered = reachableComputers(overview, here)
    expect(defaultComputer(offered, 'mini', here)).toBe('mini')
    expect(defaultComputer(offered, 'off', here)).toBe(here)
  })

  it('is held equal to the terminal app (offered states, field, request)', () => {
    expect(rustForms).toContain('ProjectField::Computer')
  })
})
