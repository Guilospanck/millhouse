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

  async function submit(e: SubmitEvent) {
    e.preventDefault()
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

<svelte:window onkeydown={(e) => e.key === 'Escape' && !busy && onclose()} />

<div class="scrim" role="presentation" onclick={() => !busy && onclose()}></div>
<div class="dlg narrow">
  <Pane title={`remove ${name}`} class="dlgp">
    {#snippet right()}esc{/snippet}
    <form class="dlg-body" onsubmit={submit} aria-label={`Remove computer ${name}`} use:dialogFocus>
      <p>Remove <b>{name}</b> from this Mac's list of computers (<code>computers.toml</code>)?</p>
      <p class="faint">Only the entry goes. Its server, tickets and agents over there are not touched; add it again at any time.</p>
      {#if error}<p class="err" role="alert">{error}</p>{/if}
      <div class="dfoot">
        <span></span>
        <span class="btns">
          <button type="button" class="btn" disabled={busy} onclick={onclose}>cancel <span class="k">esc</span></button>
          <button type="submit" class="btn danger">{busy ? 'removing...' : 'remove'}</button>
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
