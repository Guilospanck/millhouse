<script lang="ts">
  import { onMount } from 'svelte'
  import { ApiError, getPlaybook, putPlaybook } from './api'
  import { confirmDiscard } from './board'
  import { PLAYBOOK_NOT_SAVED, PLAYBOOK_STEPS_LATER, PLAYBOOK_SAVED, PLAYBOOK_UNCHANGED, clean } from './project-actions'

  let { project, dirty = $bindable(false), onsaved, onclose, onflash }: {
    project: string
    /** Unsaved edits. */
    dirty?: boolean
    onsaved: () => void
    onclose: () => void
    onflash: (t: string) => void
  } = $props()

  let text = $state('')
  let original = $state('')
  let steps = $state<string | null>(null)
  let loadError = $state<string | null>(null)
  let saveError = $state<string | null>(null)
  let loaded = $state(false)
  let busy = $state(false)

  $effect(() => {
    dirty = text !== original
  })

  // Cmd-W or a reload would drop unsaved edits without asking.
  $effect(() => {
    if (!dirty) return
    const warn = (e: BeforeUnloadEvent) => e.preventDefault()
    window.addEventListener('beforeunload', warn)
    return () => window.removeEventListener('beforeunload', warn)
  })

  onMount(async () => {
    try {
      const v = await getPlaybook(project)
      text = original = v.text
      steps = v.error ? null : v.steps
      loadError = v.error ? clean(v.error) : null
      loaded = true
    } catch (e) {
      onflash(clean(e instanceof Error ? e.message : String(e)))
      onclose()
    }
  })

  /** Back to the board; unsaved edits are asked about first (also what Escape runs). */
  export function requestClose() {
    if (confirmDiscard(dirty)) onclose()
  }

  async function save() {
    if (busy || !loaded) return
    if (!dirty) {
      onflash(PLAYBOOK_UNCHANGED)
      onclose()
      return
    }
    busy = true
    saveError = null
    try {
      await putPlaybook(project, text)
      onflash(PLAYBOOK_SAVED)
      onsaved()
    } catch (e) {
      const m = clean(e instanceof Error ? e.message : String(e))
      saveError = m
      if (!(e instanceof ApiError && e.status === 422)) onflash(m)
    } finally {
      busy = false
    }
  }
</script>

<section class="page" aria-label={`${project} playbook`}>
  <div class="head">
    <h2>{project} · playbook</h2>
    <span class="file">{project}.toml</span>
    <span class="grow"></span>
    <button type="button" class="btn" onclick={requestClose}>back to the board</button>
    <button type="button" class="btn go" disabled={busy || !loaded} onclick={save}>save</button>
  </div>
  {#if saveError}
    <div class="banner" role="alert">
      <div class="title">{PLAYBOOK_NOT_SAVED}</div>
      <pre>{saveError}</pre>
    </div>
  {:else if loadError}
    <div class="banner" role="alert"><pre>{loadError}</pre></div>
  {/if}
  <div class="cols">
    <textarea class="fld" spellcheck="false" aria-label="Playbook" bind:value={text} disabled={!loaded}></textarea>
    <div class="steps">
      <h2>steps (read-only)</h2>
      <pre>{steps ?? PLAYBOOK_STEPS_LATER}</pre>
    </div>
  </div>
</section>

<style>
  .page {
    display: flex;
    flex-direction: column;
    gap: 10px;
    flex: 1;
    min-height: 20rem;
  }
  .head {
    display: flex;
    flex-wrap: wrap;
    align-items: baseline;
    gap: 12px;
  }
  h2 {
    margin: 0;
    font: inherit;
    font-weight: 700;
    color: var(--bright);
  }
  .file {
    color: var(--faint);
  }
  .grow {
    flex: 1;
  }
  .cols {
    display: grid;
    grid-template-columns: 1fr 24rem;
    gap: 12px;
    flex: 1;
    min-height: 0;
  }
  @media (width < 900px) {
    .cols {
      grid-template-columns: 1fr;
      grid-template-rows: 2fr 1fr;
    }
  }
  textarea {
    font-family: var(--mono);
    line-height: 1.45;
    resize: none;
    height: 100%;
    padding: 8px 10px;
  }
  .steps {
    border: 1px solid var(--frame);
    border-radius: 6px;
    padding: 8px 10px;
    overflow: auto;
  }
  .steps h2 {
    margin: 0 0 8px;
    color: var(--faint);
  }
  pre {
    margin: 0;
    font-family: var(--mono);
    line-height: 1.45;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    color: var(--text);
  }
  .banner {
    border: 1px solid var(--fail);
    background: var(--sel);
    border-radius: 6px;
    padding: 8px 12px;
  }
  .title {
    font-weight: 700;
    color: var(--fail);
  }
</style>
