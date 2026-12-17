import { describe, expect, it } from 'vitest'
import { KEYWORDS, highlight } from './dockerfile'
import type { DockerPart } from './dockerfile'

// The cases of src/tui/dockerfile.rs tests.
const one = (l: string): DockerPart[] => highlight([l])[0]

describe('dockerfile highlighting', () => {
  it('classes a keyword at the start of an instruction, whatever its case', () => {
    expect(one('FROM claude-code:latest')).toEqual([['keyword', 'FROM'], ['plain', ' claude-code:latest']])
    expect(one('user node')).toEqual([['keyword', 'user'], ['plain', ' node']])
    expect(one('USER')).toEqual([['keyword', 'USER']])
    expect(one('RUNNER x')).toEqual([['plain', 'RUNNER x']])
    expect(one('apt-get update')).toEqual([['plain', 'apt-get update']])
    for (const k of KEYWORDS) expect(one(`${k} x`)[0]).toEqual(['keyword', k])
  })

  it('makes a comment line faint, keeps its indent, and a # inside a command is no comment', () => {
    expect(one('# millhouse: the toolchains c')).toEqual([['comment', '# millhouse: the toolchains c']])
    expect(one('  # RUN not a keyword')).toEqual([['plain', '  '], ['comment', '# RUN not a keyword']])
    expect(one('RUN echo a#b')).toEqual([['keyword', 'RUN'], ['plain', ' echo a#b']])
  })

  it('makes continuations and && faint and keeps the indent', () => {
    const d = ['RUN apt-get update \\', ' && apt-get install --yes x \\', ' && rm -rf /var/lib/apt/lists/*', 'USER node']
    const h = highlight(d)
    expect(h[0]).toEqual([['keyword', 'RUN'], ['plain', ' apt-get update'], ['joint', ' \\']])
    expect(h[1]).toEqual([['plain', ' '], ['joint', '&&'], ['plain', ' apt-get install --yes x'], ['joint', ' \\']])
    expect(h[2]).toEqual([['plain', ' '], ['joint', '&&'], ['plain', ' rm -rf /var/lib/apt/lists/*']])
    expect(h[3][0]).toEqual(['keyword', 'USER'])
    d.forEach((l, i) => expect(h[i].map((p) => p[1]).join('')).toBe(l))
  })

  it('does not class the first word after a continuation', () => {
    expect(highlight(['RUN echo \\', '  USER x'])[1]).toEqual([['plain', '  USER x']])
  })

  it('classes strings and leaves an open quote plain', () => {
    expect(one('ENV A="x y" B=\'z\'')).toEqual([['keyword', 'ENV'], ['plain', ' A='], ['str', '"x y"'], ['plain', ' B='], ['str', "'z'"]])
    expect(one('RUN echo "open')).toEqual([['keyword', 'RUN'], ['plain', ' echo "open']])
  })
})
