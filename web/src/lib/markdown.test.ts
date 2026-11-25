import { describe, expect, it } from 'vitest'
import { blocks, type Block, type Inline } from './markdown'
import fixture from '../../../tests/fixtures/live-markdown.json'

const t = (text: string): Inline => ({ type: 'text', text })

describe('markdown blocks', () => {
  it('headings, bullets and numbers', () => {
    expect(blocks('# One\n###### Six\n####### seven\n- a\n  * b\n    + c\n1. x\n12. y\n1) z\n#nospace')).toEqual<Block[]>([
      { type: 'heading', level: 1, inlines: [t('One')] },
      { type: 'heading', level: 6, inlines: [t('Six')] },
      { type: 'para', inlines: [t('####### seven')] },
      { type: 'bullet', indent: 0, inlines: [t('a')] },
      { type: 'bullet', indent: 1, inlines: [t('b')] },
      { type: 'bullet', indent: 2, inlines: [t('c')] },
      { type: 'numbered', number: '1', inlines: [t('x')] },
      { type: 'numbered', number: '12', inlines: [t('y')] },
      { type: 'para', inlines: [t('1) z #nospace')] },
    ])
  })

  it('bold and inline code inside a line', () => {
    expect(blocks('a **b** c `d*e*` **`f`**')).toEqual<Block[]>([
      {
        type: 'para',
        inlines: [t('a '), { type: 'bold', text: 'b' }, t(' c '), { type: 'code', text: 'd*e*' }, t(' '), { type: 'bold', text: '`f`' }],
      },
    ])
  })

  it('a fenced block keeps its lines verbatim', () => {
    expect(blocks('before\n```rust\n  # not a heading\n\n**raw**\n```\nafter')).toEqual<Block[]>([
      { type: 'para', inlines: [t('before')] },
      { type: 'code', lines: ['  # not a heading', '', '**raw**'] },
      { type: 'para', inlines: [t('after')] },
    ])
  })

  it('an unclosed fence runs to the end', () => {
    expect(blocks('```\none\ntwo')).toEqual<Block[]>([{ type: 'code', lines: ['one', 'two'] }])
  })

  it('unmatched markers stay text', () => {
    expect(blocks('a **b and `c\n\nd ** e ``\n\n****')).toEqual<Block[]>([
      { type: 'para', inlines: [t('a **b and `c')] },
      { type: 'para', inlines: [t('d ** e ``')] },
      { type: 'para', inlines: [t('****')] },
    ])
  })

  it('a tab-indented bullet is a plain paragraph', () => {
    expect(blocks('\t- a')).toEqual<Block[]>([{ type: 'para', inlines: [t('- a')] }])
  })

  it('the shared fixture cases all pass', () => {
    expect(fixture.length).toBeGreaterThanOrEqual(12)
    for (const c of fixture) expect(blocks(c.input), JSON.stringify(c.input)).toEqual(c.blocks)
  })
})
