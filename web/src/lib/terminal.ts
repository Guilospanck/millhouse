export const MAX_FRAME = 131072

/** `ws://` (or `wss://` on https) + host + the one-time path. The token is never in the URL. */
export function wsUrl(loc: { protocol: string; host: string }, path: string): string {
  const base = `${loc.protocol === 'https:' ? 'wss:' : 'ws:'}//${loc.host}`
  // Built by the URL parser, then checked: a path can never change the host.
  const u = new URL(path, base)
  if (u.host !== loc.host || !path.startsWith('/ws/')) throw new Error('unexpected terminal path')
  return u.href
}

/** The resize text frame, or null when the size is outside what the server accepts. */
export function resizeFrame(cols: number, rows: number): string | null {
  if (!Number.isInteger(cols) || !Number.isInteger(rows)) return null
  if (cols < 2 || cols > 500 || rows < 2 || rows > 200) return null
  return JSON.stringify({ type: 'resize', cols, rows })
}

/** The focus text frame: whether this viewer owns the window size. */
export function focusFrame(on: boolean): string {
  return JSON.stringify({ type: 'focus', on })
}

/** A viewer owns the window size while it is in the session and its window is in front: the
 * owner may be in the session here and in the terminal app, and types in whichever is in
 * front. */
export function ownsSize(inSession: boolean, windowFocused: boolean, domFocus = false): boolean {
  return (inSession || domFocus) && windowFocused
}

/** Calls `on` with whether the window has the keyboard: now (`hasFocus`) and on each window
 * `focus`/`blur`. Returns the function that stops watching. */
export function watchWindowFocus(
  win: EventTarget,
  hasFocus: () => boolean,
  on: (focused: boolean) => void,
): () => void {
  // `blur` and `focus` of elements do not bubble, so only the window's own reach here
  const focus = (e: Event) => {
    if (e.target === win) on(true)
  }
  const blur = (e: Event) => {
    if (e.target === win) on(false)
  }
  win.addEventListener('focus', focus)
  win.addEventListener('blur', blur)
  on(hasFocus())
  return () => {
    win.removeEventListener('focus', focus)
    win.removeEventListener('blur', blur)
  }
}

export type ServerText =
  | { type: 'exit'; code: number | null }
  /** The tmux window's size (its owner's) and whether this viewer is that owner. */
  | { type: 'size'; cols: number; rows: number; owner: boolean }
  | null

export function parseServerText(s: string): ServerText {
  try {
    const v = JSON.parse(s)
    if (v && v.type === 'exit') {
      return { type: 'exit', code: typeof v.code === 'number' ? v.code : null }
    }
    if (v && v.type === 'size' && Number.isInteger(v.cols) && Number.isInteger(v.rows) && v.cols >= 2 && v.rows >= 2) {
      return { type: 'size', cols: v.cols, rows: v.rows, owner: v.owner === true }
    }
  } catch {
    // not JSON
  }
  return null
}

export interface Grid {
  cols: number
  rows: number
}

/**
 * The smallest and largest the font gets when the terminal shows another viewer's window.
 * The floor is low on purpose: under it the window is cut off at the bottom, where the
 * agent's prompt is, and a whole window in small type can be zoomed (`z`) to read.
 */
export const MIN_FONT = 4
export const MAX_FONT_SCALE = 2

/**
 * The font size at which a window of `want` cells fills a pane that holds `natural` cells at
 * font size `base`: the window of the viewer that owns the size is shown whole, with no
 * unused cells around it (tmux draws those as dots). Rounded down to a quarter pixel, at
 * least `MIN_FONT` and at most `MAX_FONT_SCALE` times `base`.
 */
export function scaledFont(base: number, natural: Grid, want: Grid): number {
  if (natural.cols < 1 || natural.rows < 1 || want.cols < 1 || want.rows < 1) return base
  const scale = Math.min(natural.cols / want.cols, natural.rows / want.rows)
  const size = Math.floor(base * scale * 4) / 4
  return Math.max(MIN_FONT, Math.min(base * MAX_FONT_SCALE, size))
}

/** Split input into frames of at most `max` bytes. */
export function chunks(bytes: Uint8Array, max = MAX_FRAME): Uint8Array[] {
  const out: Uint8Array[] = []
  for (let i = 0; i < bytes.length; i += max) out.push(bytes.subarray(i, i + max))
  return out
}

/** Reconnect delay in ms: 1 s doubling, capped at 10 s. */
export function backoff(attempt: number): number {
  return Math.min(1000 * 2 ** Math.max(0, attempt), 10000)
}

export type Step = { kind: 'retry'; ms: number } | { kind: 'stop'; message: string }

/** What to do after a failed `POST …/terminal` (status null = network error). */
export function nextStep(status: number | null, attempt: number): Step {
  if (status === 401) return { kind: 'stop', message: 'The access token was refused. Reopen the page with a fresh token.' }
  if (status === 409) return { kind: 'stop', message: 'No agent session for this ticket.' }
  if (status === 404) return { kind: 'stop', message: 'Unknown ticket.' }
  return { kind: 'retry', ms: backoff(attempt) }
}

export function debounce<A extends unknown[]>(
  f: (...a: A) => void,
  ms: number,
  // Wrapped: a browser's `setTimeout` throws "Illegal invocation" when called as a method
  // of another object (`timer.set(...)`), which left the terminal unfitted after a resize.
  timer: { set: typeof setTimeout; clear: typeof clearTimeout } = {
    set: ((f: () => void, t?: number) => setTimeout(f, t)) as typeof setTimeout,
    clear: ((h?: ReturnType<typeof setTimeout>) => clearTimeout(h)) as typeof clearTimeout,
  },
): ((...a: A) => void) & { cancel: () => void } {
  let handle: ReturnType<typeof setTimeout> | undefined
  const call = (...a: A) => {
    if (handle !== undefined) timer.clear(handle)
    handle = timer.set(() => {
      handle = undefined
      f(...a)
    }, ms)
  }
  /** Drops a call that is still waiting. */
  call.cancel = () => {
    if (handle !== undefined) timer.clear(handle)
    handle = undefined
  }
  return call
}
