<script lang="ts">
  import { createTicket } from './api'
  import { confirmDiscard, parseTags } from './board'
  import type { Context, Priority, Ticket } from './types'

  let {
    oncreated,
    oncancel,
    projects = [],
  }: { oncreated: (t: Ticket) => void; oncancel: () => void; projects?: string[] } = $props()

  let title = $state('')
  let project = $state('')
  let context = $state<Context | ''>('')
  let tags = $state('')
  let priority = $state<Priority>('normal')
  let description = $state('')
  let busy = $state(false)
  let error = $state<string | null>(null)

  const dirty = $derived(
    title !== '' || project !== '' || context !== '' || tags !== '' || description !== '' || priority !== 'normal',
  )
  const cancel = () => {
    if (confirmDiscard(dirty)) oncancel()
  }
  const ready = $derived(title.trim() !== '' && project.trim() !== '' && context !== '')

  async function submit(e: SubmitEvent) {
    e.preventDefault()
    if (!ready || busy || context === '') return
    busy = true
    error = null
    try {
      const t = await createTicket({
        title: title.trim(),
        project: project.trim(),
        context,
        tags: parseTags(tags),
        priority,
        description,
      })
      oncreated(t)
    } catch (err) {
      error = err instanceof Error ? err.message : String(err)
    } finally {
      busy = false
    }
  }
</script>

<svelte:window onkeydown={(e) => e.key === 'Escape' && cancel()} />

<div class="backdrop" role="presentation" onclick={cancel}></div>
<form class="panel" onsubmit={submit} aria-label="New ticket">
  <h2>New ticket</h2>
  <label>Title <input bind:value={title} required /></label>
  <label>
    Project
    <input bind:value={project} list="project-names" required />
    <datalist id="project-names">
      {#each projects as p (p)}<option value={p}></option>{/each}
    </datalist>
  </label>
  <label>
    Context
    <select bind:value={context} required>
      <option value="" disabled>Choose...</option>
      <option value="personal">personal</option>
      <option value="work">work</option>
    </select>
  </label>
  <label>Tags (comma separated) <input bind:value={tags} /></label>
  <label>
    Priority
    <select bind:value={priority}>
      <option value="urgent">urgent</option>
      <option value="high">high</option>
      <option value="normal">normal</option>
      <option value="low">low</option>
    </select>
  </label>
  <label>Description <textarea rows="6" bind:value={description}></textarea></label>
  {#if error}<p class="error" role="alert">{error}</p>{/if}
  <div class="actions">
    <button type="button" onclick={cancel}>Cancel</button>
    <button type="submit" class="primary" disabled={!ready || busy}>
      {busy ? 'Creating...' : 'Create'}
    </button>
  </div>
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
  label {
    display: flex;
    flex-direction: column;
    gap: 0.25rem;
    font-size: 0.82rem;
    color: var(--muted);
  }
  input,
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
    margin: 0;
    font-size: 0.85rem;
    color: #b42318;
  }
</style>
