import { describe, expect, it } from 'vitest'
import { cleanLines, oneLine, richLines } from './rich'

const HINT =
  'Cannot connect to the Docker daemon. Is the docker daemon running?\nstart it:\n`colima start` (Colima)\n`open -a Docker` (Docker Desktop)'

describe('rich hint text', () => {
  it('shows commands as code and labels faint, one line per line', () => {
    const l = richLines(HINT)
    expect(l).toHaveLength(4)
    expect(l[1]).toEqual([{ text: 'start it:', kind: 'label' }])
    expect(l[2]).toEqual([
      { text: 'colima start', kind: 'code' },
      { text: ' (Colima)', kind: 'label' },
    ])
  })
  it('is short on one line, as the terminal app says it', () => {
    expect(oneLine(HINT)).toBe('Docker is not running · start: colima start')
    expect(oneLine('a\nb `c`')).toBe('a b c')
  })
  it('keeps line breaks and drops other control characters', () => {
    expect(cleanLines(' a\u0007b \n c ')).toBe('ab\nc')
  })
})
