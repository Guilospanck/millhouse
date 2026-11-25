/**
 * The markdown subset the live view shows: headings, bullets, numbered lists, fenced code
 * blocks, bold and inline code. No highlighting, no links, no nesting inside a line. It is
 * the same parser as `src/tui/markdown.rs`; `tests/fixtures/live-markdown.json` pins both.
 * The result is drawn with elements, never as HTML.
 */

export type Inline = { type: 'text' | 'bold' | 'code'; text: string }

export type Block =
  | { type: 'para'; inlines: Inline[] }
  | { type: 'heading'; level: number; inlines: Inline[] }
  /** `indent` is the leading spaces / 2. */
  | { type: 'bullet'; indent: number; inlines: Inline[] }
  /** `number` is the digits of the marker. */
  | { type: 'numbered'; number: string; inlines: Inline[] }
  /** The lines between the fences, verbatim. */
  | { type: 'code'; lines: string[] }

/** The lines of `text` as Rust's `str::lines` gives them: no final empty line, no trailing `\r`. */
function linesOf(text: string): string[] {
  if (text === '') return []
  const lines = text.split('\n')
  if (lines[lines.length - 1] === '') lines.pop()
  return lines.map((l) => (l.endsWith('\r') ? l.slice(0, -1) : l))
}

export function blocks(text: string): Block[] {
  const out: Block[] = []
  let para: string[] = []
  const flush = () => {
    if (para.length > 0) out.push({ type: 'para', inlines: inlines(para.join(' ')) })
    para = []
  }
  const lines = linesOf(text)
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i]
    if (line.trimStart().startsWith('```')) {
      flush()
      const code: string[] = []
      for (i++; i < lines.length && !lines[i].trimStart().startsWith('```'); i++) code.push(lines[i])
      out.push({ type: 'code', lines: code })
    } else if (line.trim() === '') {
      flush()
    } else {
      const b = lineBlock(line)
      if (b) {
        flush()
        out.push(b)
      } else {
        para.push(line.trim())
      }
    }
  }
  flush()
  return out
}

/** A heading, bullet or numbered line, or `null` for a plain one. Only spaces are indent. */
function lineBlock(line: string): Block | null {
  const hashes = /^#*/.exec(line)![0].length
  if (hashes >= 1 && hashes <= 6 && line[hashes] === ' ') {
    return { type: 'heading', level: hashes, inlines: inlines(line.slice(hashes + 1).trim()) }
  }
  const body = line.replace(/^ +/, '')
  const indent = Math.floor((line.length - body.length) / 2)
  for (const m of ['- ', '* ', '+ ']) {
    if (body.startsWith(m)) return { type: 'bullet', indent, inlines: inlines(body.slice(m.length).trim()) }
  }
  const digits = /^[0-9]*/.exec(body)![0]
  if (digits !== '' && body.slice(digits.length).startsWith('. ')) {
    return { type: 'numbered', number: digits, inlines: inlines(body.slice(digits.length + 2).trim()) }
  }
  return null
}

function inlines(s: string): Inline[] {
  const out: Inline[] = []
  let text = ''
  let rest = s
  while (rest !== '') {
    const marker = rest.startsWith('**') ? '**' : rest.startsWith('`') ? '`' : ''
    if (marker === '') {
      const c = String.fromCodePoint(rest.codePointAt(0)!)
      text += c
      rest = rest.slice(c.length)
      continue
    }
    const after = rest.slice(marker.length)
    const n = after.indexOf(marker)
    if (n > 0) {
      if (text !== '') out.push({ type: 'text', text })
      text = ''
      out.push({ type: marker === '**' ? 'bold' : 'code', text: after.slice(0, n) })
      rest = after.slice(n + marker.length)
    } else {
      text += marker
      rest = after
    }
  }
  if (text !== '') out.push({ type: 'text', text })
  return out
}
