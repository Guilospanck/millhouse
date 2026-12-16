/**
 * Text that carries a hint as lines, as the terminal app shows it (`src/tui/rich.rs`): backticks
 * mark a command (shown in `<code>`), a `(label)` after one says what it is for, and a
 * `start it:` line is a label.
 */

export interface Piece {
  text: string
  kind: 'plain' | 'code' | 'label'
}

/** The lines of `text`, each as pieces: words, commands, and labels (faint). */
export function richLines(text: string): Piece[][] {
  return text.split('\n').map((line) => {
    if (line.trimEnd() === 'start it:') return [{ text: line, kind: 'label' as const }]
    const out: Piece[] = []
    let afterCode = false
    line.split('`').forEach((part, i) => {
      if (part === '') return
      if (i % 2 === 1) {
        out.push({ text: part, kind: 'code' })
        afterCode = true
      } else {
        out.push({ text: part, kind: afterCode && part.trimStart().startsWith('(') ? 'label' : 'plain' })
      }
    })
    return out
  })
}

/**
 * `text` as one line, for a row that must stay one line: a runtime hint becomes
 * `Docker is not running · start: colima start` (the first way; the whole hint shows in the box).
 */
export function oneLine(text: string): string {
  const at = text.indexOf('\nstart it:\n')
  if (at >= 0) {
    const cmd = text.slice(at + '\nstart it:\n'.length).split('`')[1] ?? ''
    if (cmd !== '') return `${text.slice(0, at).toLowerCase().includes('podman') ? 'Podman' : 'Docker'} is not running · start: ${cmd}`
  }
  return text
    .split('\n')
    .map((l) => l.trim())
    .join(' ')
    .replace(/`/g, '')
}

/** `clean` (project-actions), but a text of several lines keeps its line breaks. */
export function cleanLines(s: string): string {
  return s
    .split('\n')
    // eslint-disable-next-line no-control-regex
    .map((l) => l.replace(/[\u0000-\u001f\u007f-\u009f]/g, '').trim())
    .join('\n')
    .trim()
}
