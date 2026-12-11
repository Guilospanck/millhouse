<script lang="ts">
  import Pane from './Pane.svelte'
  import { dialogFocus } from './dialog-focus'
  import { addComputer } from './api'
  import { confirmDiscard } from './board'
  import { addBody, checkSummary, nameOk, sshOk, stepLine } from './computer'
  import type { AddedComputer } from './types'

  let {
    onclose,
    onsaved,
    onshow,
  }: {
    onclose: () => void
    /** The computer was saved: the list should be read again. */
    onsaved: (name: string) => void
    /** `show its board` after a save. */
    onshow: (name: string) => void
  } = $props()

  let f = $state({ name: '', ssh: '', millhouse: '', osh: '', claude: '' })
  let busy = $state(false)
  let error = $state<string | null>(null)
  let reply = $state<AddedComputer | null>(null)

  const dirty = $derived(Object.values(f).some((v) => v !== ''))
  const ready = $derived(nameOk(f.name) && sshOk(f.ssh))
  const hint = $derived(
    f.name !== '' && !nameOk(f.name)
      ? 'name: 1 to 64 letters, digits, spaces, . _ or -, starting with a letter or digit'
      : f.ssh !== '' && !sshOk(f.ssh)
        ? 'ssh: a host, user@host or a Host of ~/.ssh/config: letters, digits and . _ - @ : % [ ], not starting with -'
        : null,
  )

  function cancel() {
    if (reply?.saved) onclose()
    else if (reply || confirmDiscard(dirty)) onclose()
  }

  async function run(anyway: boolean) {
    if (!ready || busy) return
    busy = true
    error = null
    try {
      reply = await addComputer(addBody(f, anyway))
      if (reply.saved) onsaved(reply.name)
    } catch (err) {
      error = err instanceof Error ? err.message : String(err)
    } finally {
      busy = false
    }
  }

  /** The check's keys, as in the terminal app: enter shows the saved computer's board; a, r, e after a failed check. */
  function checkKey(e: KeyboardEvent) {
    if (!reply || busy || e.defaultPrevented || e.ctrlKey || e.metaKey || e.altKey) return
    if (reply.saved) {
      if (e.key !== 'Enter' || (e.target as Element | null)?.closest?.('button')) return
      e.preventDefault()
      onshow(reply.name)
      return
    }
    const act = { a: () => void run(true), r: () => void run(false), e: () => (reply = null) }[e.key]
    if (!act) return
    e.preventDefault()
    act()
  }

  function submit(e: SubmitEvent) {
    e.preventDefault()
    void run(false)
  }
</script>

<svelte:window onkeydown={(e) => (e.key === 'Escape' ? !busy && cancel() : checkKey(e))} />

<div class="scrim" role="presentation" onclick={() => !busy && cancel()}></div>
<div class="dlg narrow">
  <Pane title="add computer" class="dlgp">
    {#snippet right()}esc{/snippet}
    {#if reply}
      <div class="dlg-body" role="dialog" aria-modal="true" aria-label="Add computer: check" use:dialogFocus>
        <p>Check of <b>{reply.name}</b> ({f.ssh.trim()}):</p>
        <ul class="steps">
          {#each reply.check.steps as s (s.what)}
            <li class:ok={s.ok === true} class:bad={s.ok === false} class:faint={s.ok === null}>{stepLine(s)}</li>
          {/each}
        </ul>
        {#if reply.check.advice}<p class="advice">{reply.check.advice}</p>{/if}
        <p role="status" class:err={!reply.saved} class:saved={reply.saved}>{checkSummary(reply.check, reply.saved)}</p>
        {#if error}<p class="err" role="alert">{error}</p>{/if}
        <div class="dfoot">
          <span class="faint">{reply.saved ? 'enter shows its board · esc closes' : 'a saves anyway · r checks again · e edits · esc closes'}</span>
          <span class="btns">
            {#if reply.saved}
              <button type="button" class="btn" onclick={onclose}>close <span class="k">esc</span></button>
              <button type="button" class="btn go" onclick={() => reply && onshow(reply.name)}>show its board <span class="k">⏎</span></button>
            {:else}
              <button type="button" class="btn" onclick={() => (reply = null)}>edit <span class="k">e</span></button>
              <button type="button" class="btn" disabled={busy} onclick={() => void run(false)}>{busy ? 'checking over ssh...' : 'check again'} <span class="k">r</span></button>
              <button type="button" class="btn go" disabled={busy} onclick={() => void run(true)}>save anyway <span class="k">a</span></button>
            {/if}
          </span>
        </div>
      </div>
    {:else}
      <form class="dlg-body" onsubmit={submit} aria-label="Add computer" use:dialogFocus>
        <label class="row"><span class="lab">name</span><input class="fld" bind:value={f.name} placeholder="mini" autocomplete="off" spellcheck="false" required /></label>
        <label class="row"><span class="lab">ssh</span><input class="fld" bind:value={f.ssh} placeholder="me@mini.local" autocomplete="off" spellcheck="false" required /></label>
        <label class="row"><span class="lab">millhouse</span><input class="fld" bind:value={f.millhouse} placeholder="millhouse" autocomplete="off" spellcheck="false" /></label>
        <label class="row"><span class="lab">osh</span><input class="fld" bind:value={f.osh} placeholder="osh" autocomplete="off" spellcheck="false" /></label>
        <label class="row"><span class="lab">claude</span><input class="fld" bind:value={f.claude} placeholder="claude" autocomplete="off" spellcheck="false" /></label>
        <p class="faint">ssh: user@host or a Host of ~/.ssh/config, with a key. The programs: only when they are not on that computer's PATH.</p>
        {#if hint}<p class="faint" role="status">{hint}</p>{/if}
        {#if error}<p class="err" role="alert">{error}</p>{/if}
        <div class="dfoot">
          <span><kbd>tab</kbd> next field · <kbd>enter</kbd> checks and adds · <kbd>esc</kbd> cancels</span>
          <span class="btns">
            <button type="button" class="btn" disabled={busy} onclick={cancel}>cancel <span class="k">esc</span></button>
            <button type="submit" class="btn go" disabled={!ready || busy}>{busy ? 'checking over ssh...' : 'check and add'} <span class="k">⏎</span></button>
          </span>
        </div>
      </form>
    {/if}
  </Pane>
</div>

<style>
  .steps {
    list-style: none;
    margin: 4px 0;
    padding: 0;
  }
  .steps li.ok {
    color: var(--done);
  }
  .steps li.bad {
    color: var(--fail);
  }
  .faint {
    color: var(--faint);
  }
  .advice {
    color: var(--bright);
  }
  .saved {
    color: var(--bright);
    font-weight: 700;
  }
</style>
