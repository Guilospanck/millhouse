/** A token copied off a wrapped screen: all whitespace and box-drawing characters (U+2500..U+257F) dropped. */
export function cleanToken(s: string): string {
  return s.replace(/[\s\u2500-\u257F]/g, '')
}

const KEY = 'millhouse-token'
let memory: string | null = null

/**
 * The API token: taken from `#token=...` in the URL once (then the hash is cleared),
 * otherwise from sessionStorage. Never logged, never put in a query string.
 */
export function getToken(): string | null {
  const m = /(?:^#|&)token=([^&]*)/.exec(location.hash)
  if (m) {
    let token = m[1]
    try {
      token = decodeURIComponent(token)
    } catch {
      // malformed escape: use the raw value
    }
    try {
      sessionStorage.setItem(KEY, token)
    } catch {
      // storage unavailable: keep the token for this page load only
    }
    history.replaceState(null, '', location.pathname + location.search)
    memory = token
    return token
  }
  if (memory) return memory
  try {
    return sessionStorage.getItem(KEY)
  } catch {
    return null
  }
}
