<script lang="ts">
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

<div class="backdrop" role="presentation" onclick={cancel}></div>
<form class="panel" onsubmit={submit} aria-label="New project" use:dialogFocus>
  <h2>New project</h2>
  {#if reply}
    <div role="status">
      {#each reply.lines as line}<p><code>{line}</code></p>{/each}
    </div>
    <div class="actions">
      <button type="button" class="primary" onclick={cancel}>Close</button>
    </div>
  {:else}
    <fieldset>
      <label class="inline"><input type="radio" bind:group={mode} value="new" /> New repository</label>
      <label class="inline"><input type="radio" bind:group={mode} value="existing" /> Existing repository</label>
    </fieldset>
    <label>Name <input bind:value={name} required /></label>
    <label>
      Context
      <select bind:value={context} required>
        <option value="" disabled>Choose...</option>
        <option value="personal">personal</option>
        <option value="work">work</option>
      </select>
    </label>
    {#if mode === 'new'}
      <label class="inline"><input type="checkbox" bind:checked={isPublic} /> Public repository</label>
    {:else}
      <label>Repository URL (optional) <input bind:value={repoUrl} /></label>
    {/if}
    <label>Description <textarea rows="4" bind:value={description} required={mode === 'new'}></textarea></label>
    {#if error}<p class="error" role="alert">{error}</p>{/if}
    <div class="actions">
      <button type="button" onclick={cancel}>Cancel</button>
      <button type="submit" class="primary" disabled={!ready || busy}>
        {busy ? 'Working...' : mode === 'new' ? 'Create' : 'Add'}
      </button>
    </div>
  {/if}
</form>

<style>
  .backdrop {
    position: fixed;
    inset: 0;
    background: rgba(0, 0, 0, 0.4);
    z-index: 20;
  }
  .panel {
    position: fixed;
    z-index: 21;
    top: 10vh;
    left: 50%;
    transform: translateX(-50%);
    width: min(32rem, 94vw);
    max-height: 80vh;
    overflow-y: auto;
    box-sizing: border-box;
    display: flex;
    flex-direction: column;
    gap: 0.7rem;
    padding: 1rem;
    background: var(--card);
    border: 1px solid var(--border);
    border-radius: 8px;
  }
  h2 {
    margin: 0;
    font-size: 1.05rem;
  }
  fieldset {
    display: flex;
    gap: 1rem;
    border: 0;
    margin: 0;
    padding: 0;
  }
  label {
    display: flex;
    flex-direction: column;
    gap: 0.25rem;
    font-size: 0.82rem;
    color: var(--muted);
  }
  label.inline {
    flex-direction: row;
    align-items: center;
  }
  p {
    margin: 0;
    overflow-wrap: anywhere;
  }
  input:not([type='radio']):not([type='checkbox']),
  select,
  textarea {
    font: inherit;
    color: var(--text);
    background: var(--bg);
    border: 1px solid var(--border);
    border-radius: 6px;
    padding: 0.4rem 0.5rem;
  }
  .actions {
    display: flex;
    justify-content: flex-end;
    gap: 0.5rem;
  }
  button {
    font: inherit;
    padding: 0.4rem 0.9rem;
    border-radius: 6px;
    border: 1px solid var(--border);
    background: var(--card);
    color: var(--text);
    cursor: pointer;
  }
  button.primary {
    background: var(--accent);
    border-color: var(--accent);
    color: #fff;
  }
  button:disabled {
    opacity: 0.5;
    cursor: not-allowed;
  }
  .error {
    font-size: 0.85rem;
    color: #b42318;
  }
</style>
