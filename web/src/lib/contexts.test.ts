import { describe, expect, it } from 'vitest'
import rust from '../../../src/tui/contexts_box.rs?raw'
import { CONTEXTS_HINT, detailLines, removeBlock, removeQuestion } from './contexts'
import type { ContextSummary } from './types'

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
describe('contexts box', () => {
  it('shows every setting and the projects using it', () => {
    const l = detailLines(row())
    expect(l[2]).toBe('providers: claude-code')
    expect(l[3]).toBe("toolchains: osh's defaults")
    expect(l[4]).toBe('stage limit: none')
    expect(l[5]).toBe('used by: app, lib')
    const w = detailLines(row({ providers: [], toolchains: ['go'], stage_max_secs: 900, projects: [] }))
    expect(w[2]).toBe('providers: none')
    expect(w[3]).toBe('toolchains: go')
    expect(w[4]).toBe('stage limit: 900 s')
    expect(w[5]).toBe('used by: no project')
  })

  it('refuses a removal while a project uses the context, naming them', () => {
    expect(removeBlock(row())).toBe('[contexts.personal] is used by app, lib: move or remove them first')
    expect(removeBlock(row({ projects: [] }))).toBeNull()
    expect(removeQuestion('work')).toBe('remove [contexts.work] from config.toml?')
  })

  it('the texts are the terminal app\'s', () => {
    expect(rust).toContain(`pub const HINT: &str = "${CONTEXTS_HINT}";`)
    expect(rust).toContain('format!("used by: {}", r.projects.join(", "))')
    expect(rust).toContain('"[contexts.{}] is used by {}: move or remove them first"')
    expect(rust).toContain('"used by: no project"')
    expect(rust).toContain('"stage limit: {}"')
    expect(rust).toContain("\"osh's defaults\"")
  })
})
