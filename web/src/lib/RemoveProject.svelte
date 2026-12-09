<script lang="ts">
  import { onMount } from 'svelte'
  import { dialogFocus } from './dialog-focus'
  import {
    DELETES,
    KEEPS,
    MAX_TYPED,
    REMOVE_HINT,
    REMOVING_HINT,
    confirmRemove,
    removalProgress,
    removePrompt,
  } from './project-actions'
  import type { RemoveBox } from './project-actions'
  import type { ProjectEntry } from './types'

  let { box, entry, onconfirm, onclose }: {
    box: RemoveBox
    entry: ProjectEntry | undefined
    onconfirm: () => void
    onclose: () => void
  } = $props()

  let typed = $state('')
  let wrong = $state(false)
  let input = $state<HTMLInputElement>()

  onMount(() => input?.focus())

  function submit() {
    if (box.state.kind !== 'asking') return
    const r = confirmRemove({ ...box, typed })
    if (r === 'confirm') onconfirm()
    else wrong = r.wrong
  }
</script>

<div class="backdrop" role="presentation" onclick={onclose}></div>
<form
  class="panel"
  use:dialogFocus
  aria-label={`Remove project ${box.project}`}
  onsubmit={(e) => {
    e.preventDefault()
    submit()
  }}
>
  <h2>remove {box.project}</h2>
  {#if box.unfinished}<p class="error">{box.unfinished}</p>{/if}
  <p>{DELETES}</p>
  {#each box.deletes as line, i (i)}<p class="line">- {line}</p>{/each}
  <p>{KEEPS}</p>
  {#each box.keeps as line, i (i)}<p class="line">- {line}</p>{/each}
  {#if box.state.kind === 'asking'}
    <label>
      {removePrompt(box.project)}
      <input
        bind:this={input}
        bind:value={typed}
        oninput={() => (wrong = false)}
        maxlength={MAX_TYPED}
        class:wrong
        aria-invalid={wrong}
        autocomplete="off"
        spellcheck="false"
      />
    </label>
    <p class="hint">{REMOVE_HINT}</p>
    <div class="actions">
      <button type="button" onclick={onclose}>Cancel</button>
      <button type="submit" class="danger">Remove</button>
    </div>
  {:else if box.state.kind === 'removing'}
    {#each removalProgress(entry) as s (s.label)}
      <p class="step" class:done={s.mark === '✓'} class:now={s.mark === '…'}>
        <span class="mark">{s.mark}</span>{s.label}
      </p>
    {/each}
    <p class="hint">{REMOVING_HINT}</p>
    <div class="actions"><button type="button" onclick={onclose}>Close</button></div>
  {:else}
    <p class="error" role="alert">{box.state.message}</p>
    <div class="actions"><button type="button" onclick={onclose}>Close</button></div>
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
  p {
    margin: 0;
  }
  .line {
    padding-left: 1rem;
    font-size: 0.9rem;
  }
  label {
    display: flex;
    flex-direction: column;
    gap: 0.25rem;
    font-size: 0.82rem;
    color: var(--muted);
  }
  input {
    font: inherit;
    color: var(--text);
    background: var(--bg);
    border: 1px solid var(--border);
    border-radius: 6px;
    padding: 0.4rem 0.5rem;
  }
  input.wrong {
    border-color: var(--del);
  }
  .hint {
    color: var(--muted);
    font-size: 0.82rem;
  }
  .step {
    font-family: ui-monospace, monospace;
    font-size: 0.88rem;
    color: var(--muted);
  }
  .step.done {
    color: var(--add);
  }
  .step.now {
    color: var(--text);
  }
  .mark {
    display: inline-block;
    width: 1.2rem;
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
  button.danger {
    border-color: var(--del);
    color: var(--del);
    font-weight: 600;
  }
  .error {
    font-size: 0.85rem;
    color: var(--del);
  }
</style>
