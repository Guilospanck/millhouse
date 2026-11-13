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
