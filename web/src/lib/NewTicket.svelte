<script lang="ts">
  import { dialogFocus } from './dialog-focus'
  import { createTicket } from './api'
  import { confirmDiscard, parseTags } from './board'
  import { unknownProject } from './projects'
  import Picker from './Picker.svelte'
  import { projectItems } from './picker'
  import { readRecentProject, writeRecentProject } from './settings'
  import type { Priority, ProjectEntry, Ticket } from './types'

  const store = () => {
    try {
      return localStorage
    } catch {
      return null
    }
  }

  let {
    oncreated,
    oncancel,
    projects = [],
    onnewproject,
    escapeEnabled = true,
  }: {
    oncreated: (t: Ticket) => void
    oncancel: () => void
    projects?: ProjectEntry[]
    /** The `+ new project` row of the picker: open the new-project form with this name. */
    onnewproject?: (name: string) => void
    /** False while a layer on top (the new-project form) owns Escape. */
    escapeEnabled?: boolean
  } = $props()

  let title = $state('')
  let project = $state('')
  let tags = $state('')
  let priority = $state<Priority>('normal')
  let description = $state('')
  let busy = $state(false)
  let error = $state<string | null>(null)

  const dirty = $derived(
    title !== '' || project !== '' || tags !== '' || description !== '' || priority !== 'normal',
  )
  const cancel = () => {
    if (confirmDiscard(dirty)) oncancel()
  }
  // A ticket names a registered project and runs in that project's context.
  const projectError = $derived(unknownProject(project, projects.map((p) => p.name)))
  const ready = $derived(title.trim() !== '' && project.trim() !== '' && projectError === null)

  async function submit(e: SubmitEvent) {
    e.preventDefault()
    if (!ready || busy) return
    busy = true
    error = null
    try {
      const t = await createTicket({
        title: title.trim(),
        project: project.trim(),
        tags: parseTags(tags),
        priority,
        description,
      })
      writeRecentProject(project.trim(), store())
      oncreated(t)
    } catch (err) {
      error = err instanceof Error ? err.message : String(err)
    } finally {
      busy = false
    }
  }
</script>

<svelte:window onkeydown={(e) => e.key === 'Escape' && !e.defaultPrevented && escapeEnabled && cancel()} />

<div class="backdrop" role="presentation" onclick={cancel}></div>
<form class="panel" onsubmit={submit} aria-label="New ticket" use:dialogFocus>
  <h2>New ticket</h2>
  <label>Title <input bind:value={title} required /></label>
  <div class="field">
    Project
    <Picker
      bind:value={project}
      items={projectItems(projects, readRecentProject(store()))}
      noun="projects"
      label="Project"
      newLabel="new project"
      onnew={onnewproject}
    />
  </div>
  {#if projectError}<p class="error" role="alert">{projectError}</p>{/if}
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
  label,
  .field {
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
