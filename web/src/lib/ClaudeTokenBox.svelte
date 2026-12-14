<script lang="ts">
  import { checkClaudeToken, storeClaudeToken } from './api'
  import { CHECKING, elsewhere, errorText, HOW, providerOf, reasonOf, resultText, SETUP_COMMAND, stateWord, tokenToSend } from './claude-token-box'
  import type { RunnerStatus } from './types'

  let { status, computer = null, ondone = () => {} }: {
    /** The runner status of the board shown (`claude_tokens`). */
    status: RunnerStatus | null
    /** The board's computer; null is this Mac (the only one a token is pasted on). */
    computer?: string | null
    /** A store or a check finished: load the runner status again. */
    ondone?: () => void
  } = $props()

  // The token lives only in this field: never in a store or localStorage, cleared on send.
  let field = $state('')
  let busy = $state(false)
  let result = $state<string | null>(null)
  let failed = $state(false)

  const provider = $derived(providerOf(status))
  const word = $derived(stateWord(status, provider))
  const reason = $derived(reasonOf(status, provider))
  const checkedAt = $derived(status?.claude_tokens?.[provider]?.checked_at ?? null)
  const local = $derived(computer === null)

  async function run(stored: boolean, token: string | null) {
    busy = true
    failed = false
    result = CHECKING
    try {
      const h = stored && token !== null ? await storeClaudeToken(provider, token) : await checkClaudeToken(provider)
      const r = resultText(stored, h)
      result = r.text
      failed = r.failed
      ondone()
    } catch (e) {
      failed = true
      result = errorText(e, token ?? '')
    } finally {
      busy = false
    }
  }

  function save() {
    if (busy || !local) return
    const token = tokenToSend(field)
    field = ''
    if (token === null) {
      failed = true
      result = 'paste the token first'
      return
    }
    void run(true, token)
  }

  function check() {
    if (!busy) void run(false, null)
  }

  async function copy() {
    try {
      await navigator.clipboard.writeText(SETUP_COMMAND)
      failed = false
      result = `copied ${SETUP_COMMAND}`
    } catch {
      result = `run ${SETUP_COMMAND}`
    }
  }
</script>

<section class="token" aria-label="Claude token for agents">
  <h3>Claude token for agents</h3>
  <p>
    {provider} <span class:ok={word === 'ok'} class:bad={word === 'bad'}>{word}</span>{#if checkedAt}<span class="faint"> · checked {new Date(checkedAt).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' })}</span>{/if}
  </p>
  {#if reason}<p class="faint">{reason}</p>{/if}
  {#if local}
    <p>{HOW}</p>
    <button type="button" class="btn" onclick={() => void copy()}>Copy {SETUP_COMMAND}</button>
    <form onsubmit={(e) => { e.preventDefault(); save() }}>
      <input
        type="password"
        autocomplete="off"
        spellcheck="false"
        aria-label="Claude token"
        class="fld"
        bind:value={field}
      />
      <button type="submit" class="btn go" disabled={busy}>save</button>
    </form>
  {:else}
    <p>{elsewhere(computer ?? '')}</p>
  {/if}
  <button type="button" class="btn" disabled={busy} onclick={check}>Check again</button>
  {#if result}<p role={failed ? 'alert' : 'status'} class:err={failed}>{result}</p>{/if}
</section>

<style>
  .token {
    display: flex;
    flex-direction: column;
    gap: 10px;
  }
  h3 {
    margin: 0;
    font: inherit;
    font-weight: 700;
    color: var(--bright);
  }
  p {
    margin: 0;
    overflow-wrap: anywhere;
  }
  .faint {
    color: var(--faint);
  }
  .ok {
    color: var(--done);
  }
  .bad {
    color: var(--fail);
  }
  .btn {
    align-self: flex-start;
  }
  form {
    display: flex;
    gap: 8px;
  }
</style>
