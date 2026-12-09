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
    <button type="button" onclick={requestClose}>Back to the board</button>
    <button type="button" class="primary" disabled={busy || !loaded} onclick={save}>Save</button>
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
    <textarea spellcheck="false" aria-label="Playbook" bind:value={text} disabled={!loaded}></textarea>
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
    gap: 0.7rem;
    flex: 1;
    min-height: 20rem;
  }
  .head {
    display: flex;
    flex-wrap: wrap;
    align-items: baseline;
    gap: 0.8rem;
  }
  h2 {
    margin: 0;
    font-size: 0.85rem;
    text-transform: uppercase;
    letter-spacing: 0.04em;
    color: var(--muted);
  }
  .file {
    color: var(--muted);
    font-size: 0.8rem;
  }
  .grow {
    flex: 1;
  }
  .cols {
    display: grid;
    grid-template-columns: 1fr 24rem;
    gap: 0.9rem;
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
    font-family: ui-monospace, monospace;
    font-size: 0.8rem;
    line-height: 1.45;
    color: var(--text);
    background: var(--card);
    border: 1px solid var(--border);
    border-radius: 6px;
    padding: 0.5rem 0.6rem;
    resize: none;
    box-sizing: border-box;
    width: 100%;
    height: 100%;
  }
  .steps {
    background: var(--column);
    border-radius: 8px;
    padding: 0.6rem;
    overflow: auto;
  }
  .steps h2 {
    margin: 0 0 0.5rem;
  }
  pre {
    margin: 0;
    font-family: ui-monospace, monospace;
    font-size: 0.75rem;
    line-height: 1.45;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    color: var(--text);
  }
  .banner {
    border: 1px solid #d92d20;
    background: #d92d201a;
    border-radius: 6px;
    padding: 0.6rem 0.9rem;
  }
  .title {
    font-weight: 600;
    color: var(--del);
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
</style>
