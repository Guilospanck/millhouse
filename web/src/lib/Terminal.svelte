<script lang="ts">
  import { onDestroy } from 'svelte'
  import { Terminal } from '@xterm/xterm'
  import { FitAddon } from '@xterm/addon-fit'
  import '@xterm/xterm/css/xterm.css'
  import { ApiError, openTerminal, paneImage } from './api'
  import { wsPath } from './computer'
  import {
    backoff,
    chunks,
    debounce,
    focusFrame,
    MIN_FONT,
    nextStep,
    ownsSize,
    parseServerText,
    resizeFrame,
    scaledFont,
    watchWindowFocus,
    wsUrl,
  } from './terminal'
  import type { Grid } from './terminal'
  import { Keyed } from './keyed'
  import { isLeaveKey } from './keymap'
  import { readImage } from './images'
  import { ANSI } from './theme'
  import { NOT_CONNECTED, pasteImage, UPLOADING } from './paste'

  let {
    id,
    active = false,
    focused = false,
    refocus = 0,
    onleave = () => {},
    onenter = () => {},
    onflash = () => {},
  }: {
    id: string
    active?: boolean
    /** True focuses the terminal, false blurs it; the server hears it as the viewer's focus
     * while the browser window is in front. */
    focused?: boolean
    /** Bumped to take the keyboard back while `focused` stays true (a click moved it away). */
    refocus?: number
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
  /** The window's size while another viewer owns it and this terminal shows it scaled. */
  let scaled = $state.raw<Grid | null>(null)
  const FONT = 12

  $effect(() => {
    if (!termRef) return
    void refocus
    if (focused) termRef.focus()
    else termRef.blur()
  })

  // Whether the browser window has the keyboard; the server hears `focused` only while it does.
  let windowFocused = $state(true)
  $effect(() => watchWindowFocus(window, () => document.hasFocus(), (f) => (windowFocused = f)))
  // `focused` is the parent's say; the drawer passes none, so the keyboard being inside the
  // terminal counts too (typing there claims the window's size).
  let hostFocus = $state(false)
  const owns = $derived(ownsSize(focused, windowFocused, hostFocus))

  // The socket while it is open, so a focus change reaches the server.
  let openSocket = $state.raw<WebSocket | null>(null)
  $effect(() => {
    const on = owns
    if (openSocket?.readyState === WebSocket.OPEN) openSocket.send(focusFrame(on))
  })

  // The terminal and its socket. Restarted only for another ticket, pane element or
  // "Reopen": the effect also re-runs when the parent's row object is replaced (every runner
  // status poll), and that must not reconnect.
  const session = new Keyed()
  onDestroy(() => session.stop())
  $effect(() => {
    session.update([generation, active, el, id], () => {
    if (!active || !el) return
    const host = el
    const style = getComputedStyle(host)
    const term = new Terminal({
      cursorBlink: true,
      fontFamily: style.getPropertyValue('--mono').trim() || 'ui-monospace, monospace',
      fontSize: FONT,
      scrollback: 0, // tmux keeps the scrollback
      // Bold keeps its colour, as in most terminals: bold black on a coloured tmux
      // status bar would otherwise turn grey and become hard to read.
      drawBoldTextInBrightColors: false,
      theme: {
        background: style.getPropertyValue('--bg').trim() || '#161616',
        // The agent's text in white: the grey --text was too close to the background.
        foreground: style.getPropertyValue('--bright').trim() || '#f2f4f8',
        cursor: style.getPropertyValue('--bright').trim() || '#f2f4f8',
        selectionBackground: style.getPropertyValue('--sel').trim() || '#262626',
        ...ANSI,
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
      hostFocus = true
      if (!focused) onenter()
    }
    const onFocusOut = (e: FocusEvent) => {
      if (!(e.relatedTarget instanceof Node && host.contains(e.relatedTarget))) hostFocus = false
    }
    host.addEventListener('focusin', onFocusIn)
    host.addEventListener('focusout', onFocusOut)
    termRef = term

    let ws: WebSocket | null = null
    let timer: ReturnType<typeof setTimeout> | undefined
    let tick: ReturnType<typeof setInterval> | undefined
    let attempt = 0
    let done = false
    // What the server last said of the tmux window: its size and whether it is ours.
    let view: (Grid & { owner: boolean }) | null = null
    let sent: string | null = null

    // Sizes the terminal. The window is ours (or nothing is known yet): the normal font,
    // as many cells as fit the pane. Another viewer's: exactly that viewer's cells, with
    // the font scaled so they fill the pane; cells past the window would be tmux's dots.
    const layout = () => {
      term.options.fontSize = FONT
      const natural = view && !view.owner ? fit.proposeDimensions() : undefined
      if (view && natural && natural.cols > 0 && natural.rows > 0) {
        let size = scaledFont(FONT, natural, view)
        term.options.fontSize = size
        let room = fit.proposeDimensions()
        // Cell sizes are not exactly proportional to the font: step down until it fits.
        while (room && size > MIN_FONT && (room.cols < view.cols || room.rows < view.rows)) {
          size -= 0.25
          term.options.fontSize = size
          room = fit.proposeDimensions()
        }
        term.resize(Math.min(view.cols, room?.cols ?? view.cols), Math.min(view.rows, room?.rows ?? view.rows))
        scaled = { cols: view.cols, rows: view.rows }
      } else {
        fit.fit()
        scaled = null
      }
      const f = resizeFrame(term.cols, term.rows)
      if (f && f !== sent && ws?.readyState === WebSocket.OPEN) {
        ws.send(f)
        sent = f
      }
    }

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
      let url: string
      try {
        url = wsUrl(location, wsPath(path))
      } catch (e) {
        // A path this page did not expect: no socket is opened, and no retry.
        conn = { kind: 'stopped', message: e instanceof Error ? e.message : String(e) }
        return
      }
      const socket = new WebSocket(url)
      socket.binaryType = 'arraybuffer'
      ws = socket
      let exited = false
      view = null
      socket.onopen = () => {
        attempt = 0
        conn = { kind: 'live' }
        const f = resizeFrame(term.cols, term.rows)
        if (f) socket.send(f)
        sent = f
        socket.send(focusFrame(owns))
        openSocket = socket
      }
      socket.onmessage = (ev) => {
        if (typeof ev.data === 'string') {
          const msg = parseServerText(ev.data)
          if (msg?.type === 'exit') {
            exited = true
            conn = { kind: 'ended' }
          } else if (msg?.type === 'size' && ws === socket) {
            view = msg
            layout()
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
      // typing here claims the size again, also after another viewer took it by typing
      // (the server ignores the claim from the viewer that already owns it)
      if (owns) ws.send(focusFrame(true))
      for (const c of chunks(new TextEncoder().encode(d))) ws.send(c as Uint8Array<ArrayBuffer>)
    })
    const onResize = debounce(layout, 100)
    const observer = new ResizeObserver(onResize)
    observer.observe(host)
    void connect()

    return () => {
      done = true
      termRef = null
      disposed = true
      host.removeEventListener('focusin', onFocusIn)
      host.removeEventListener('focusout', onFocusOut)
      hostFocus = false
      onResize.cancel()
      host.removeEventListener('paste', onPaste, true)
      clearTimers()
      observer.disconnect()
      input.dispose()
      const s = ws
      ws = null
      s?.close()
      term.dispose()
      scaled = null
    }
    })
  })
</script>

<div class="terminal">
  <div class="screen" bind:this={el}></div>
  <p class="status muted" role="status">
    {#if conn.kind === 'connecting'}
      connecting…
    {:else if conn.kind === 'live' && scaled}
      {scaled.cols}×{scaled.rows} · the size of the viewer typed in last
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
