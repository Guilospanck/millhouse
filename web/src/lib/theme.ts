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
