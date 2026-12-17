<script lang="ts">
  import { checkClaudeToken, storeClaudeToken } from './api'
  import { CHECKING, elsewhere, failureOf, HOW, providerOf, reasonOf, resultText, SETUP_COMMAND, stateWord, tokenToSend } from './claude-token-box'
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
  // The token sent, kept only after a pre-check that could not tell (for "Store anyway");
  // dropped by any other answer, a new paste or another button.
  let pending = $state<string | null>(null)

  const provider = $derived(providerOf(status))
  const word = $derived(stateWord(status, provider))
  const reason = $derived(reasonOf(status, provider))
  const checkedAt = $derived(status?.claude_tokens?.[provider]?.checked_at ?? null)
  const local = $derived(computer === null)

  async function run(stored: boolean, token: string | null, unchecked = false) {
    busy = true
    failed = false
    pending = null
    result = CHECKING
    try {
      const h = stored && token !== null ? await storeClaudeToken(provider, token, unchecked) : await checkClaudeToken(provider)
      const r = resultText(stored, h)
      result = r.text
      failed = r.failed
      ondone()
    } catch (e) {
      failed = true
      const f = failureOf(e, token ?? '')
      result = f.text
      if (stored && !unchecked && f.storeAnyway) pending = token
    } finally {
      busy = false
    }
  }

  function storeAnyway() {
    const token = pending
    if (busy || !local || token === null) return
    void run(true, token, true)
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
    <!-- No <form>: a submitted password field invites a password manager to save the token. -->
    <div class="row">
      <input
        type="password"
        autocomplete="one-time-code"
        data-1p-ignore
        data-lpignore="true"
        data-bwignore
        data-form-type="other"
        onkeydown={(e) => { if (e.key === 'Enter') { e.preventDefault(); save() } }}
        spellcheck="false"
        aria-label="Claude token"
        class="fld"
        oninput={() => (pending = null)}
        bind:value={field}
      />
      <button type="button" class="btn go" disabled={busy || field === ''} title={field === '' ? 'paste the token first' : undefined} onclick={save}>save</button>
    </div>
  {:else}
    <p>{elsewhere(computer ?? '')}</p>
  {/if}
  <button type="button" class="btn" disabled={busy} onclick={check}>Check again</button>
  {#if result}<p role={failed ? 'alert' : 'status'} class:err={failed}>{result}</p>{/if}
  {#if pending !== null && local && !busy}
    <button type="button" class="btn" onclick={storeAnyway}>Store anyway</button>
  {/if}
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
  .row {
    display: flex;
    gap: 8px;
  }
</style>
