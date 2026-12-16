import { describe, expect, it } from 'vitest'

const files = import.meta.glob('../**/*.svelte', { query: '?raw', import: 'default', eager: true }) as Record<string, string>
const src = (name: string) => files[`./${name}.svelte`] ?? ''

/** Text a row shows with a `…` when it does not fit keeps its full text in a tooltip. */
describe('ellipsized text keeps its full text reachable', () => {
  const cases: [string, string][] = [
    ['Card', '<span class="c-title"'],
    ['Card', '<span class="c-meta" title='],
    ['Board', '<h2 title='],
    ['Picker', '<span class="name" title='],
    ['Picker', '<span class="detail" title='],
    ['ProjectList', '<span class="hname" title='],
    ['ProjectList', '<span class="name" title='],
    ['Agents', '<span class="title" title='],
    ['Agents', '<span class="step" title='],
    ['Agents', '<span class="cstep" title='],
  ]
  for (const [file, snippet] of cases) {
    it(`${file}: ${snippet}`, () => {
      const s = src(file)
      expect(s.includes(snippet), snippet).toBe(true)
    })
  }
  it('the card title carries its text', () => {
    expect(src('Card')).toContain('title={title}')
  })
})
