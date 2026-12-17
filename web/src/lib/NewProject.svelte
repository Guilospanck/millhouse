<script lang="ts">
  import Cycle from './Cycle.svelte'
  import Pane from './Pane.svelte'
  import { untrack } from 'svelte'
  import { dialogFocus } from './dialog-focus'
  import { addContext, addProject, createProject, getContexts } from './api'
  import { confirmDiscard } from './board'
  import { VISIBILITY_NOTE, existingProjectBody, needsTemplate, newProjectBody, templateError, templateHelp, toolchainsText, togglePick } from './projects'
  import { CATALOG_IDS } from './toolchains'
  import type { Context, ContextsInfo } from './types'

  let {
    oncreated,
    oncancel,
    name: initialName = '',
    context: initialContext = 'personal',
    computers,
    computer: initialComputer,
  }: {
    /** The project's name and the computer it was made on, to show it there. */
    oncreated: (ticketId: string | null, made: { computer: string; project: string }) => void
    oncancel: () => void
    /** Pre-fills the name field (from the picker's `+ new project` row). */
    name?: string
    /** The context to start on: the one of the project the user came from. */
    context?: Context
    /** The computers that can be reached now; with one, the field is only text. */
    computers: string[]
    /** The computer to start on: the one of the selection. */
    computer: string
  } = $props()

  let name = $state(untrack(() => initialName))
  let context = $state<Context>(untrack(() => initialContext))
  let computer = $state(untrack(() => initialComputer))
  let description = $state('')
  let isPublic = $state(false)
  let repoUrl = $state('')
  let toolchains = $state<string[]>([])
  /** What this computer's server says about contexts; `null` until it answers (then nothing extra is asked). */
  let info = $state<ContextsInfo | null>(null)
  /** The clone URL of a context the config lacks. */
  let template = $state('')
  const asks = $derived(needsTemplate(info, context))
  // the contexts are the chosen computer's; ask again when it changes (a late answer of the one left is dropped)
  $effect(() => {
    const c = computer
    info = null
    template = ''
    getContexts(c)
      .then((i) => {
        if (c === computer) info = i
      })
      .catch(() => {})
  })
  $effect(() => {
    if (asks && template === '' && info) template = info.default_template
  })
  let busy = $state(false)
  let error = $state<string | null>(null)
  let reply = $state<{ lines: string[]; ticketId: string | null; computer: string; project: string } | null>(null)

  const dirty = $derived(name !== '' || description !== '' || repoUrl !== '' || toolchains.length > 0 || isPublic)
  const cancel = () => {
    if (reply) oncreated(reply.ticketId, { computer: reply.computer, project: reply.project })
    else if (confirmDiscard(dirty)) oncancel()
  }
  /** As in the terminal app's form: a repository adds that existing one; none creates a new repository. */
  const existing = $derived(repoUrl.trim() !== '')
  const ready = $derived(name.trim() !== '' && (existing || description.trim() !== ''))

  async function submit(e: SubmitEvent) {
    e.preventDefault()
    if (!ready || busy) return
    if (asks) {
      const bad = templateError(template)
      if (bad) {
        error = bad
        return
      }
    }
    busy = true
    error = null
    try {
      // a context the config lacks is written first; the server uses it at once
      if (asks) {
        await addContext(context, template.trim(), computer)
        if (info) info = { ...info, contexts: [...info.contexts, context] }
      }
      if (!existing) {
        const r = await createProject(newProjectBody({ name, context, description, isPublic, toolchains }), computer)
        reply = {
          lines: [`Created ${r.repo_url}.`, `Ticket ${r.ticket_id} was added. Clone it with:`, r.clone_command],
          ticketId: r.ticket_id,
          computer,
          project: name.trim(),
        }
      } else {
        const r = await addProject(existingProjectBody({ name, context, repoUrl, description, toolchains }), computer)
        reply = { lines: [r.note ?? `Added ${r.project.name}.`], ticketId: null, computer, project: r.project.name }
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
        {#if computers.length > 1}
          <div class="row"><span class="lab">computer</span><Cycle values={computers} value={computer} label="Computer" onchange={(v) => (computer = v)} /></div>
        {:else}
          <div class="row"><span class="lab">computer</span><span>{computer}</span></div>
        {/if}
        <label class="row"><span class="lab">name</span><input class="fld" bind:value={name} required /></label>
        <div class="row"><span class="lab">context</span><Cycle values={['personal', 'work']} value={context} label="Context" onchange={(v) => (context = v as Context)} /></div>
        {#if asks && info}
          <label class="row"><span class="lab">clone url</span><input class="fld" bind:value={template} aria-label="Clone URL of the new context" /></label>
          <p class="faint">{templateHelp(context, info.config_path)}</p>
        {/if}
        <label class="row"><span class="lab">description</span><input class="fld sans" bind:value={description} required={!existing} /></label>
        <label class="row"><span class="lab">repository</span><input class="fld" placeholder="an existing repository's URL, or empty" bind:value={repoUrl} /></label>
        {#if existing}
          <p class="faint">{VISIBILITY_NOTE}</p>
        {:else}
          <div class="row"><span class="lab">visibility</span><Cycle values={['private', 'public']} value={isPublic ? 'public' : 'private'} label="Visibility" onchange={(v) => (isPublic = v === 'public')} /></div>
        {/if}
        <div class="row"><span class="lab">toolchains</span><span class="faint" aria-live="polite">{toolchainsText(toolchains, existing)}</span></div>
        <div class="picks" role="group" aria-label="Toolchains">
          {#each CATALOG_IDS as id (id)}
            {@const on = toolchains.includes(id)}
            <button type="button" class="pick" class:on role="checkbox" aria-checked={on} onclick={() => (toolchains = togglePick(toolchains, id, CATALOG_IDS))}>[{on ? 'x' : ' '}] {id}</button>
          {/each}
        </div>
        <p class="faint">{existing ? 'adds the existing repository' : 'creates a new repository (leave repository empty)'}</p>
        {#if error}<p class="err" role="alert">{error}</p>{/if}
        <div class="dfoot">
          <span><kbd>tab</kbd> next field · <kbd>enter</kbd> saves · <kbd>esc</kbd> cancels</span>
          <span class="btns">
            <button type="button" class="btn" onclick={cancel}>cancel <span class="k">esc</span></button>
            <button type="submit" class="btn go" disabled={!ready || busy}>
              {busy ? 'working...' : existing ? 'add' : 'create'} <span class="k">⏎</span>
            </button>
          </span>
        </div>
      {/if}
    </form>
  </Pane>
</div>

<style>
  .faint {
    color: var(--faint);
    margin: 0;
  }
  .picks {
    display: flex;
    flex-wrap: wrap;
    gap: 4px 12px;
  }
  .pick {
    font: inherit;
    background: none;
    border: 0;
    padding: 0;
    color: var(--text, inherit);
    cursor: pointer;
    white-space: pre;
  }
  .pick.on {
    color: var(--bright, inherit);
  }
</style>
