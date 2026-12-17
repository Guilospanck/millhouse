// Dockerfile syntax highlighting for the image box: the class of each piece of a line. Mirrors
// src/tui/dockerfile.rs.
//
// Instruction keywords (`FROM`, `RUN`, ...) are classed only at the start of an instruction (not on
// the lines after a trailing `\`); a line whose first character is `#` is a comment; a trailing
// `\`, `&&` and `||` are faint; text in quotes is a string; the rest is plain. Leading and inner
// spaces are kept exactly.

export type DockerClass = 'plain' | 'keyword' | 'comment' | 'joint' | 'str'

export type DockerPart = [DockerClass, string]

/** Every Dockerfile instruction. */
export const KEYWORDS = [
  'FROM',
  'RUN',
  'CMD',
  'LABEL',
  'MAINTAINER',
  'EXPOSE',
  'ENV',
  'ADD',
  'COPY',
  'ENTRYPOINT',
  'VOLUME',
  'USER',
  'WORKDIR',
  'ARG',
  'ONBUILD',
  'STOPSIGNAL',
  'HEALTHCHECK',
  'SHELL',
]

function push(out: DockerPart[], cls: DockerClass, text: string) {
  if (text === '') return
  const last = out[out.length - 1]
  if (last && last[0] === cls) last[1] += text
  else out.push([cls, text])
}

/** The pieces of one line; `cont`: the line before ended with `\` (this one goes on its instruction,
 * so its first word is no keyword). */
function highlightLine(line: string, cont: boolean): DockerPart[] {
  const out: DockerPart[] = []
  const body = line.trimStart()
  push(out, 'plain', line.slice(0, line.length - body.length))
  if (body.startsWith('#')) {
    push(out, 'comment', body)
    return out
  }
  let rest = body
  if (!cont) {
    const word = /^[A-Za-z]*/.exec(rest)![0]
    const after = rest.slice(word.length)
    if (KEYWORDS.includes(word.toUpperCase()) && (after === '' || /^\s/.test(after))) {
      push(out, 'keyword', word)
      rest = after
    }
  }
  // a trailing `\` is a joint of its own
  const trimmed = rest.trimEnd()
  let tail = ''
  if (trimmed.endsWith('\\')) {
    const t = trimmed.slice(0, -1).trimEnd()
    tail = rest.slice(t.length)
    rest = t
  }
  const cs = [...rest]
  let plain = ''
  let i = 0
  while (i < cs.length) {
    const c = cs[i]
    const close = c === '"' || c === "'" ? cs.indexOf(c, i + 1) : -1
    if (close !== -1) {
      push(out, 'plain', plain)
      plain = ''
      push(out, 'str', cs.slice(i, close + 1).join(''))
      i = close + 1
    } else if (i + 1 < cs.length && (c === '&' || c === '|') && cs[i + 1] === c) {
      push(out, 'plain', plain)
      plain = ''
      push(out, 'joint', c + c)
      i += 2
    } else {
      plain += c
      i += 1
    }
  }
  push(out, 'plain', plain)
  push(out, 'joint', tail)
  return out
}

/** The pieces of each line of a Dockerfile. */
export function highlight(lines: string[]): DockerPart[][] {
  let cont = false
  return lines.map((l) => {
    const out = highlightLine(l, cont)
    const t = l.trim()
    cont = !t.startsWith('#') && t.endsWith('\\')
    return out
  })
}
