import { getToken } from './token'

const RETRY_MS = 2000

/**
 * Calls `onChange` for every `changed` event from /api/events. EventSource cannot send
 * the Authorization header, so this reads the stream with fetch. Reconnects after 2 s.
 * Returns a function that stops it.
 */
export function subscribe(onChange: () => void): () => void {
  const ctrl = new AbortController()
  let timer: ReturnType<typeof setTimeout> | undefined

  async function run(): Promise<void> {
    const token = getToken()
    if (!token) return
    try {
      const res = await fetch('/api/events', {
        headers: { Authorization: `Bearer ${token}`, Accept: 'text/event-stream' },
        signal: ctrl.signal,
      })
      if (!res.ok || !res.body) throw new Error(`events: ${res.status}`)
      const reader = res.body.pipeThrough(new TextDecoderStream()).getReader()
      let buf = ''
      let event = ''
      for (;;) {
        const { value, done } = await reader.read()
        if (done) break
        buf += value
        let nl: number
        while ((nl = buf.indexOf('\n')) >= 0) {
          const line = buf.slice(0, nl).replace(/\r$/, '')
          buf = buf.slice(nl + 1)
          if (line === '') {
            if (event === 'changed') onChange()
            event = ''
          } else if (line.startsWith('event:')) {
            event = line.slice(6).trim()
          }
        }
      }
    } catch {
      // aborted or failed: fall through to the retry below
    }
    if (!ctrl.signal.aborted) timer = setTimeout(run, RETRY_MS)
  }

  void run()
  return () => {
    ctrl.abort()
    clearTimeout(timer)
  }
}
