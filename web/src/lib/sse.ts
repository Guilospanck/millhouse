/**
 * Incremental Server-Sent Events parser. Feed it text chunks (split anywhere); it calls
 * `onEvent(name, data)` once per completed event. Comment lines (":...") are ignored.
 */
export function createSseParser(onEvent: (name: string, data: string) => void) {
  let buf = ''
  let name = ''
  let data: string[] = []
  return function feed(chunk: string): void {
    buf += chunk
    let nl: number
    while ((nl = buf.indexOf('\n')) >= 0) {
      const line = buf.slice(0, nl).replace(/\r$/, '')
      buf = buf.slice(nl + 1)
      if (line === '') {
        if (name !== '' || data.length > 0) onEvent(name || 'message', data.join('\n'))
        name = ''
        data = []
      } else if (line.startsWith(':')) {
        // keepalive comment
      } else {
        const i = line.indexOf(':')
        const field = i < 0 ? line : line.slice(0, i)
        const value = i < 0 ? '' : line.slice(i + 1).replace(/^ /, '')
        if (field === 'event') name = value
        else if (field === 'data') data.push(value)
      }
    }
  }
}
