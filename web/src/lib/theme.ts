/** Tile colours, in the TUI's order (`TILES` in src/tui/theme.rs). */
export const TILES: readonly string[] = ['#7aa2f7', '#ff9e64', '#9ece6a', '#bb9af7']

/** A tile colour fixed by the project's name: FNV-1a (32 bit) over its UTF-8 bytes, like `tile_color` in the TUI. */
export function tileColor(project: string): string {
  let h = 0x811c9dc5
  for (const b of new TextEncoder().encode(project)) {
    h ^= b
    h = Math.imul(h, 0x01000193) >>> 0
  }
  return TILES[h % TILES.length]
}

/** The first character, upper-cased; `?` for an empty or missing name. */
export function tileLetter(project: string | null): string {
  const first = project ? [...project][0] : undefined
  return first ? first.toUpperCase() : '?'
}

function luminance(hex: string): number {
  const [r, g, b] = [1, 3, 5].map((i) => {
    const c = parseInt(hex.slice(i, i + 2), 16) / 255
    return c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4
  })
  return 0.2126 * r + 0.7152 * g + 0.0722 * b
}

/** WCAG contrast ratio of two `#rrggbb` colours. */
export function contrast(fg: string, bg: string): number {
  const [a, b] = [luminance(fg), luminance(bg)]
  return (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05)
}

/**
 * The 16 ANSI colours for the session terminal, from the app's own tokens. xterm.js's default
 * palette has a dark blue that turns tmux's status bar into dim text on navy; in the TUI the
 * owner's terminal palette draws it light with dark text, and this keeps the web close to that.
 */
export const ANSI = {
  black: '#262626',
  red: '#f7768e',
  green: '#9ece6a',
  yellow: '#e0af68',
  blue: '#7aa2f7',
  magenta: '#bb9af7',
  cyan: '#7dcfff',
  white: '#a8a8a8',
  brightBlack: '#808080',
  brightRed: '#ff8fa3',
  brightGreen: '#b3e28a',
  brightYellow: '#ffc777',
  brightBlue: '#9ab8ff',
  brightMagenta: '#cdb2ff',
  brightCyan: '#a4e0ff',
  brightWhite: '#f2f4f8',
} as const

/** A context's own colour, fixed by its name (`context_hex` in src/tui/theme.rs); not a tile colour, orange means "needs you". */
export const CONTEXT_COLORS: Readonly<Record<string, string>> = { personal: '#7aa2f7', work: '#9ece6a' }

export function contextColor(name: string): string {
  return CONTEXT_COLORS[name] ?? '#f2f4f8'
}
