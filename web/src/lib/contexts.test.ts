import { describe, expect, it } from 'vitest'
import rust from '../../../src/tui/contexts_box.rs?raw'
import {
  APPLIES_KEEP,
  APPLIES_NOW,
  CONTEXTS_NOTE,
  FIELDS,
  canRemove,
  contextsHint,
  fieldValue,
  inputText,
  removeQuestion,
  shown,
  usedBy,
  usedShort,
} from './contexts'
import type { ContextSummary, ContextsInfo } from './types'

const row = (over: Partial<ContextSummary> = {}): ContextSummary => ({
  name: 'personal',
  repo_url_template: 'https://github.com/me/{project}.git',
  image: 'claude-code:latest',
  providers: ['claude-code'],
  toolchains: [],
  stage_max_secs: null,
  projects: ['app', 'lib'],
  ...over,
})

// The cases of src/tui/contexts_box.rs tests.
describe('contexts view', () => {
  it('says what each setting is and who uses the context', () => {
    const w = row({ providers: ['a', 'b'], toolchains: ['go'], stage_max_secs: 900, projects: [] })
    expect(usedShort(row())).toBe('used by: 2 projects')
    expect(usedShort(row({ projects: ['a'] }))).toBe('used by: 1 project')
    expect(usedShort(w)).toBe('(no project)')
    expect(usedBy(row())).toBe('app, lib')
    expect(shown(row(), 3)).toBe("osh's defaults")
    expect(shown(row(), 4)).toBe('none')
    expect(shown(w, 2)).toBe('a, b')
    expect(shown(w, 4)).toBe('900 s per step')
    expect(inputText(w, 2)).toBe('a, b')
    expect(inputText(w, 4)).toBe('900')
  })

  it('sends lists and the limit as values and refuses a bad number', () => {
    expect(fieldValue(2, ' a, b ,,c')).toEqual({ value: ['a', 'b', 'c'] })
    expect(fieldValue(3, '')).toEqual({ value: [] })
    expect(fieldValue(4, '90')).toEqual({ value: 90 })
    expect(fieldValue(4, '')).toEqual({ value: null })
    expect(fieldValue(0, ' u ')).toEqual({ value: 'u' })
    expect('error' in fieldValue(4, 'ten')).toBe(true)
  })

  it('offers only the keys that work', () => {
    const two = { details: false, rows: 2, canAdd: false, canRemove: false }
    expect(contextsHint(two)).toBe('j/k move · enter opens · e edit as text · esc closes')
    expect(contextsHint({ ...two, rows: 1, canAdd: true })).toBe('enter opens · e edit as text · a add · esc closes')
    expect(contextsHint({ ...two, canRemove: true })).toContain('x remove')
    expect(contextsHint({ ...two, details: true })).toBe('j/k move · enter edits · e edit as text · esc back')
  })

  it('removes only an unused context when there are two', () => {
    const info = (n: number) => ({ details: Array(n).fill(row()) }) as unknown as ContextsInfo
    expect(canRemove(info(2), row())).toBe(false)
    expect(canRemove(info(2), row({ projects: [] }))).toBe(true)
    expect(canRemove(info(1), row({ projects: [] }))).toBe(false)
    expect(removeQuestion('work')).toBe('remove [contexts.work] from config.toml?')
  })

  it("the texts are the terminal app's", () => {
    expect(rust).toContain(`pub const TITLE_NOTE: &str = "${CONTEXTS_NOTE}";`)
    expect(rust).toContain(`pub const APPLIES_NOW: &str = "${APPLIES_NOW}";`)
    expect(rust).toContain(`pub const APPLIES_KEEP: &str = "${APPLIES_KEEP}";`)
    for (const f of FIELDS) {
      expect(rust).toContain(`"${f.key}"`)
      expect(rust).toContain(`"${f.label}"`)
      expect(rust).toContain(`"${f.help}"`)
    }
    for (const t of ['"j/k move"', '"enter opens"', '"enter edits"', '"e edit as text"', '"x remove"', '"esc back"', '"esc closes"', '"a add"'])
      expect(rust).toContain(t)
    expect(rust).toContain('"used by: {n} projects"')
    expect(rust).toContain('"{s} s per step"')
    expect(rust).toContain("\"osh's defaults\"")
  })
})
