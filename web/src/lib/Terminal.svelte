<script lang="ts">
  import { Terminal } from '@xterm/xterm'
  import { FitAddon } from '@xterm/addon-fit'
  import '@xterm/xterm/css/xterm.css'
  import { ApiError, openTerminal } from './api'
  import { backoff, chunks, debounce, nextStep, parseServerText, resizeFrame, wsUrl } from './terminal'

  let { id, active = false }: { id: string; active?: boolean } = $props()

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

  $effect(() => {
    void generation
    if (!active || !el) return
    const host = el
    const style = getComputedStyle(host)
    const term = new Terminal({
      cursorBlink: true,
      fontFamily: 'ui-monospace, monospace',
      scrollback: 0, // tmux keeps the scrollback
      theme: {
        background: style.getPropertyValue('--bg').trim() || undefined,
        foreground: style.getPropertyValue('--text').trim() || undefined,
      },
    })
    const fit = new FitAddon()
    term.loadAddon(fit)
    term.open(host)
    fit.fit()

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
    border: 1px solid var(--border);
    border-radius: 4px;
    padding: 0.25rem;
    overflow: hidden;
  }
  .status {
    margin: 0;
    min-height: 1.2em;
    font-size: 0.78rem;
  }
  .muted {
    color: var(--muted);
  }
</style>
