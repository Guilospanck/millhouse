<script lang="ts">
  import Cycle from './Cycle.svelte'
  import { untrack } from 'svelte'
  const PRIORITIES = ['urgent', 'high', 'normal', 'low'] as const
  /** Where the ticket runs, as the terminal app's form says (`COMPUTER_NOTE`). */
  const COMPUTER_NOTE = 'this computer / any free'
  import { dialogFocus } from './dialog-focus'
  import { createTicket } from './api'
  import { confirmDiscard, parseTags } from './board'
  import { unknownProject } from './projects'
  import Pane from './Pane.svelte'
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
    project: initialProject = '',
    onnewproject,
    escapeEnabled = true,
  }: {
    oncreated: (t: Ticket) => void
    oncancel: () => void
    projects?: ProjectEntry[]
    /** The project to start on. */
    project?: string
    /** The `+ new project` row of the picker: open the new-project form with this name. */
    onnewproject?: (name: string) => void
    /** False while a layer on top (the new-project form) owns Escape. */
    escapeEnabled?: boolean
  } = $props()

  let title = $state('')
  let project = $state(untrack(() => initialProject))
  let tags = $state('')
  let priority = $state<Priority>('normal')
  let description = $state('')
  let form = $state<HTMLFormElement>()
  let busy = $state(false)
  let error = $state<string | null>(null)

  const dirty = $derived(
    title !== '' || project !== untrack(() => initialProject) || tags !== '' || description !== '' || priority !== 'normal',
  )
  const cancel = () => {
    if (confirmDiscard(dirty)) oncancel()
  }
  // A ticket names a registered project and runs in that project's context.
  let pickerOpen = $state(false)
  const projectError = $derived(unknownProject(project, projects.map((p) => p.name)))
  const ready = $derived(title.trim() !== '' && project.trim() !== '' && projectError === null)

  /**
   * As in the terminal app's form: enter saves from any field (shift-enter or alt-enter adds a
   * line to the description), and ctrl-s saves.
   */
  function onformkey(e: KeyboardEvent) {
    if (e.defaultPrevented || e.isComposing) return
    const save = (e.key === 's' || e.key === 'S') && (e.ctrlKey || e.metaKey) && !e.altKey
    const enter = e.key === 'Enter' && !e.shiftKey && !e.altKey
    if (!save && !enter) return
    e.preventDefault()
    e.stopPropagation()
    form?.requestSubmit()
  }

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

<div class="scrim" role="presentation" onclick={cancel}></div>
<div class="dlg">
  <Pane title="new ticket" class="dlgp">
    {#snippet right()}esc{/snippet}
    <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
    <form class="dlg-body" bind:this={form} onsubmit={submit} onkeydown={onformkey} aria-label="New ticket" use:dialogFocus>
      <label class="row"><span class="lab">title</span><input class="fld sans" bind:value={title} required /></label>
      <div class="row">
        <span class="lab">project</span>
        <Picker
          bind:value={project}
          items={projectItems(projects, readRecentProject(store()))}
          noun="projects"
          label="Project"
          newLabel="new project"
          onnew={onnewproject}
          bind:open={pickerOpen}
        />
      </div>
      {#if projectError && !pickerOpen}<p class="err" role="alert">{projectError}</p>{/if}
      <label class="row"><span class="lab">tags</span><input class="fld" placeholder="comma separated" bind:value={tags} /></label>
      <label class="row"><span class="lab">description</span><textarea class="fld sans" rows="6" bind:value={description}></textarea></label>
      <div class="row"><span class="lab">priority</span><Cycle values={PRIORITIES} value={priority} label="Priority" onchange={(v) => (priority = v as Priority)} /></div>
      <div class="row"><span class="lab">computer</span><span class="faint">{COMPUTER_NOTE}</span></div>
      {#if error}<p class="err" role="alert">{error}</p>{/if}
      <div class="dfoot">
        <span><kbd>tab</kbd> next field · <kbd>enter</kbd> saves · <kbd>ctrl-s</kbd> saves · <kbd>esc</kbd> cancels</span>
        <span class="btns">
          <button type="button" class="btn" onclick={cancel}>cancel <span class="k">esc</span></button>
          <button type="submit" class="btn go" disabled={!ready || busy}>
            {busy ? 'creating...' : 'create'} <span class="k">⏎</span>
          </button>
        </span>
      </div>
    </form>
  </Pane>
</div>

<style>
  .faint {
    color: var(--faint);
  }
</style>
