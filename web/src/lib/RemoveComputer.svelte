<script lang="ts">
  import Pane from './Pane.svelte'
  import { dialogFocus } from './dialog-focus'
  import { removeComputer } from './api'

  let {
    name,
    onclose,
    onremoved,
  }: {
    name: string
    onclose: () => void
    onremoved: (name: string) => void
  } = $props()

  let busy = $state(false)
  let error = $state<string | null>(null)

  /** `y` removes, as in the terminal app. */
  function onkey(e: KeyboardEvent) {
    if (e.key === 'Escape') return !busy && onclose()
    if ((e.key === 'y' || e.key === 'Y') && !e.ctrlKey && !e.metaKey && !e.altKey && !e.defaultPrevented) {
      e.preventDefault()
      void remove()
    }
  }

  async function submit(e: SubmitEvent) {
    e.preventDefault()
    await remove()
  }

  async function remove() {
    if (busy) return
    busy = true
    error = null
    try {
      await removeComputer(name)
      onremoved(name)
    } catch (err) {
      error = err instanceof Error ? err.message : String(err)
    } finally {
      busy = false
    }
  }
</script>

<svelte:window onkeydown={onkey} />

<div class="scrim" role="presentation" onclick={() => !busy && onclose()}></div>
<div class="dlg narrow">
  <Pane title={`remove ${name}`} class="dlgp">
    {#snippet right()}esc{/snippet}
    <form class="dlg-body" onsubmit={submit} aria-label={`Remove computer ${name}`} use:dialogFocus>
      <p>Remove <b>{name}</b> from this computer's list of computers (computers.toml)? Its server, tickets and agents over there are not touched.</p>
      {#if error}<p class="err" role="alert">{error}</p>{/if}
      <div class="dfoot">
        <span class="faint">{busy ? 'removing...' : error ? 'esc closes' : 'y removes · esc cancels'}</span>
        <span class="btns">
          <button type="button" class="btn" disabled={busy} onclick={onclose}>cancel <span class="k">esc</span></button>
          <button type="submit" class="btn danger">{busy ? 'removing...' : 'remove'} <span class="k">y</span></button>
        </span>
      </div>
    </form>
  </Pane>
</div>

<style>
  .faint {
    color: var(--faint);
  }
  .danger {
    color: var(--fail);
  }
</style>
