<script lang="ts">
  import Cycle from './Cycle.svelte'
  import Pane from './Pane.svelte'
  import Toggle from './Toggle.svelte'
  import { untrack } from 'svelte'
  import { dialogFocus } from './dialog-focus'
  import { addProject, createProject } from './api'
  import { confirmDiscard } from './board'
  import { existingProjectBody, newProjectBody } from './projects'
  import type { Context } from './types'

  let {
    oncreated,
    oncancel,
    name: initialName = '',
  }: {
    oncreated: (ticketId: string | null) => void
    oncancel: () => void
    /** Pre-fills the name field (from the picker's `+ new project` row). */
    name?: string
  } = $props()

  let mode = $state<'new' | 'existing'>('new')
  let name = $state(untrack(() => initialName))
  let context = $state<Context | ''>('')
  let description = $state('')
  let isPublic = $state(false)
  let repoUrl = $state('')
  let busy = $state(false)
  let error = $state<string | null>(null)
  let reply = $state<{ lines: string[]; ticketId: string | null } | null>(null)

  const dirty = $derived(name !== '' || context !== '' || description !== '' || repoUrl !== '' || isPublic)
  const cancel = () => {
    if (reply) oncreated(reply.ticketId)
    else if (confirmDiscard(dirty)) oncancel()
  }
  const ready = $derived(name.trim() !== '' && context !== '' && (mode !== 'new' || description.trim() !== ''))

  async function submit(e: SubmitEvent) {
    e.preventDefault()
    if (!ready || busy || context === '') return
    busy = true
    error = null
    try {
      if (mode === 'new') {
        const r = await createProject(newProjectBody({ name, context, description, isPublic }))
        reply = {
          lines: [`Created ${r.repo_url}.`, `Ticket ${r.ticket_id} was added. Clone it with:`, r.clone_command],
          ticketId: r.ticket_id,
        }
      } else {
        const r = await addProject(existingProjectBody({ name, context, repoUrl, description }))
        reply = { lines: [r.note ?? `Added ${r.project.name}.`], ticketId: null }
      }
    } catch (err) {
      error = err instanceof Error ? err.message : String(err)
    } finally {
      busy = false
    }
  }
</script>

<svelte:window onkeydown={(e) => e.key === 'Escape' && cancel()} />

<div class="scrim" role="presentation" onclick={cancel}></div>
<div class="dlg narrow">
  <Pane title="new project" class="dlgp">
    {#snippet right()}esc{/snippet}
    <form class="dlg-body" onsubmit={submit} aria-label="New project" use:dialogFocus>
      {#if reply}
        <div role="status">
          {#each reply.lines as line}<p><code>{line}</code></p>{/each}
        </div>
        <div class="dfoot">
          <span></span>
          <span class="btns"><button type="button" class="btn go" onclick={cancel}>close <span class="k">esc</span></button></span>
        </div>
      {:else}
        <Cycle values={['new', 'existing']} value={mode} label="Repository" segmented labels={{ new: 'new repository', existing: 'existing repository' }} onchange={(v) => (mode = v as typeof mode)} />
        <label class="row"><span class="lab">name</span><input class="fld" bind:value={name} required /></label>
        <div class="row"><span class="lab">context</span><Cycle values={['personal', 'work']} value={context} label="Context" onchange={(v) => (context = v as Context)} /></div>
        {#if mode === 'new'}
          <Toggle bind:checked={isPublic} label="public repository" />
        {:else}
          <label class="row"><span class="lab">repo url</span><input class="fld" placeholder="optional" bind:value={repoUrl} /></label>
        {/if}
        <label class="row"><span class="lab">description</span><textarea class="fld sans" rows="4" bind:value={description} required={mode === 'new'}></textarea></label>
        {#if error}<p class="err" role="alert">{error}</p>{/if}
        <div class="dfoot">
          <span><kbd>tab</kbd> next field · <kbd>esc</kbd> cancels</span>
          <span class="btns">
            <button type="button" class="btn" onclick={cancel}>cancel <span class="k">esc</span></button>
            <button type="submit" class="btn go" disabled={!ready || busy}>
              {busy ? 'working...' : mode === 'new' ? 'create' : 'add'}
            </button>
          </span>
        </div>
      {/if}
    </form>
  </Pane>
</div>
