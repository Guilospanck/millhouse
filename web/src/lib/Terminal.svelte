<script lang="ts">
  import { Terminal } from '@xterm/xterm'
  import { FitAddon } from '@xterm/addon-fit'
  import '@xterm/xterm/css/xterm.css'
  import { ApiError, openTerminal, paneImage } from './api'
  import {
    backoff,
    chunks,
    debounce,
    focusFrame,
    nextStep,
    ownsSize,
    parseServerText,
    resizeFrame,
    watchWindowFocus,
    wsUrl,
  } from './terminal'
  import { isLeaveKey } from './keymap'
  import { readImage } from './images'
  import { NOT_CONNECTED, pasteImage, UPLOADING } from './paste'

  let {
    id,
    active = false,
    focused = false,
    onleave = () => {},
    onenter = () => {},
    onflash = () => {},
  }: {
    id: string
    active?: boolean
    /** True focuses the terminal, false blurs it; the server hears it as the viewer's focus
     * while the browser window is in front. */
    focused?: boolean
    /** Ctrl-] was pressed in the terminal. */
    onleave?: () => void
    /** The terminal took the focus (a click into the pane). */
    onenter?: () => void
    onflash?: (text: string) => void
  } = $props()

  type State =
    | { kind: 'connecting' }
    | { kind: 'live' }
    | { kind: 'lost'; secs: number }
    | { kind: 'ended' }
    | { kind: 'stopped'; message: string }

  let el = $state<HTMLDivElement>()
  let conn = $state<State>({ kind: 'connecting' })
  // Bumped by "Reopen" to rebuild the terminal.
  let generation = $state(0)
  let termRef = $state.raw<Terminal | null>(null)

  $effect(() => {
    if (!termRef) return
    if (focused) termRef.focus()
    else termRef.blur()
  })

  // Whether the browser window has the keyboard; the server hears `focused` only while it does.
  let windowFocused = $state(true)
  $effect(() => watchWindowFocus(window, () => document.hasFocus(), (f) => (windowFocused = f)))
  const owns = $derived(ownsSize(focused, windowFocused))

  // The socket while it is open, so a focus change reaches the server.
  let openSocket = $state.raw<WebSocket | null>(null)
  $effect(() => {
    const on = owns
    if (openSocket?.readyState === WebSocket.OPEN) openSocket.send(focusFrame(on))
  })

  $effect(() => {
    void generation
    if (!active || !el) return
    const host = el
    const style = getComputedStyle(host)
    const term = new Terminal({
      cursorBlink: true,
      fontFamily: style.getPropertyValue('--mono').trim() || 'ui-monospace, monospace',
      fontSize: 12,
      scrollback: 0, // tmux keeps the scrollback
      theme: {
        background: style.getPropertyValue('--bg').trim() || '#161616',
        foreground: style.getPropertyValue('--text').trim() || '#a8a8a8',
        cursor: style.getPropertyValue('--bright').trim() || '#f2f4f8',
        selectionBackground: style.getPropertyValue('--sel').trim() || '#262626',
      },
    })
    const fit = new FitAddon()
    term.loadAddon(fit)
    term.open(host)
    fit.fit()
    // The terminal would send Ctrl-] to the pane; it leaves the session instead.
    term.attachCustomKeyEventHandler((e) => {
      if (e.type === 'keydown' && isLeaveKey(e)) {
        onleave()
        return false
      }
      return true
    })
    // An image on the clipboard is kept in the sandbox share and its path typed into the pane.
    let disposed = false
    const onPaste = (e: ClipboardEvent) => {
      const file = [...(e.clipboardData?.files ?? [])].find((f) => f.type.startsWith('image/'))
      if (!file) return
      e.preventDefault()
      e.stopPropagation()
      onflash(UPLOADING)
      void pasteImage(id, file, { read: readImage, upload: paneImage }).then((r) => {
        if ('error' in r) onflash(r.error)
        else if (disposed || conn.kind !== 'live') onflash(NOT_CONNECTED)
        else term.paste(r.type)
      })
    }
    host.addEventListener('paste', onPaste, true)
    const onFocusIn = () => {
      if (!focused) onenter()
    }
    host.addEventListener('focusin', onFocusIn)
    termRef = term

    let ws: WebSocket | null = null
    let timer: ReturnType<typeof setTimeout> | undefined
    let tick: ReturnType<typeof setInterval> | undefined
    let attempt = 0
    let done = false

    const clearTimers = () => {
      clearTimeout(timer)
      clearInterval(tick)
    }
    const retryIn = (ms: number) => {
      let left = Math.ceil(ms / 1000)
      conn = { kind: 'lost', secs: left }
      clearTimers()
      tick = setInterval(() => {
        left = Math.max(0, left - 1)
        conn = { kind: 'lost', secs: left }
      }, 1000)
      timer = setTimeout(() => {
        clearInterval(tick)
        void connect()
      }, ms)
    }

    async function connect() {
      if (done) return
      conn = { kind: 'connecting' }
      let path: string
      try {
        path = await openTerminal(id, { cols: term.cols, rows: term.rows })
      } catch (e) {
        if (done) return
        const step = nextStep(e instanceof ApiError ? e.status : null, attempt++)
        if (step.kind === 'stop') conn = { kind: 'stopped', message: step.message }
        else retryIn(step.ms)
        return
      }
      if (done) return
      const socket = new WebSocket(wsUrl(location, path))
      socket.binaryType = 'arraybuffer'
      ws = socket
      let exited = false
      socket.onopen = () => {
        attempt = 0
        conn = { kind: 'live' }
        const f = resizeFrame(term.cols, term.rows)
        if (f) socket.send(f)
        socket.send(focusFrame(owns))
        openSocket = socket
      }
      socket.onmessage = (ev) => {
        if (typeof ev.data === 'string') {
          if (parseServerText(ev.data)?.type === 'exit') {
            exited = true
            conn = { kind: 'ended' }
          }
        } else {
          term.write(new Uint8Array(ev.data as ArrayBuffer))
        }
      }
      socket.onclose = () => {
        if (openSocket === socket) openSocket = null
        if (done || ws !== socket) return
        ws = null
        if (exited) return
        retryIn(backoff(attempt++))
      }
    }

    const input = term.onData((d) => {
      if (ws?.readyState !== WebSocket.OPEN) return
      for (const c of chunks(new TextEncoder().encode(d))) ws.send(c as Uint8Array<ArrayBuffer>)
    })
    const onResize = debounce(() => {
      fit.fit()
      const f = resizeFrame(term.cols, term.rows)
      if (f && ws?.readyState === WebSocket.OPEN) ws.send(f)
    }, 100)
    const observer = new ResizeObserver(onResize)
    observer.observe(host)
    void connect()

    return () => {
      done = true
      termRef = null
      disposed = true
      host.removeEventListener('focusin', onFocusIn)
      host.removeEventListener('paste', onPaste, true)
      clearTimers()
      observer.disconnect()
      input.dispose()
      const s = ws
      ws = null
      s?.close()
      term.dispose()
    }
  })
</script>

<div class="terminal">
  <div class="screen" bind:this={el}></div>
  <p class="status muted" role="status">
    {#if conn.kind === 'connecting'}
      connecting…
    {:else if conn.kind === 'lost'}
      connection lost · retrying in {conn.secs}s
    {:else if conn.kind === 'ended'}
      the session's terminal closed
      <button type="button" onclick={() => { conn = { kind: 'connecting' }; generation++ }}>Reopen</button>
    {:else if conn.kind === 'stopped'}
      {conn.message}
    {/if}
  </p>
</div>

<style>
  .terminal {
    display: flex;
    flex-direction: column;
    gap: 0.3rem;
  }
  .screen {
    height: 28rem;
    max-height: 70vh;
    background: var(--bg);
    border: 1px solid var(--faint-line);
    border-radius: 3px;
    padding: 2px;
    overflow: hidden;
  }
  .status {
    margin: 0;
    min-height: 1.2em;
    color: var(--faint);
  }
  .muted {
    color: var(--faint);
  }
</style>
