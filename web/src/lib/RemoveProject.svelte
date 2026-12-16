<script lang="ts">
  import { onMount } from 'svelte'
  import Pane from './Pane.svelte'
  import { dialogFocus } from './dialog-focus'
  import {
    DELETES,
    KEEPS,
    MAX_TYPED,
    REMOVING_HINT,
    confirmRemove,
    removalProgress,
    removeHint,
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

<div class="scrim" role="presentation" onclick={onclose}></div>
<div class="dlg narrow">
  <Pane title={`remove ${box.project}`} class="dlgp">
    {#snippet right()}esc{/snippet}
    <form
      class="dlg-body"
      use:dialogFocus
      aria-label={`Remove project ${box.project}`}
      onsubmit={(e) => {
        e.preventDefault()
        submit()
      }}
    >
      {#if box.unfinished}<p class="err">{box.unfinished}</p>{/if}
      <p>{DELETES}</p>
      {#each box.deletes as line, i (i)}<p class="line">- {line}</p>{/each}
      <p>{KEEPS}</p>
      {#each box.keeps as line, i (i)}<p class="line">- {line}</p>{/each}
      {#if box.state.kind === 'asking'}
        <label class="ask">
          {removePrompt(box.project)}
          <input
            class="fld"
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
        <div class="dfoot">
          <span class="hintline">{removeHint(box.project, typed)}</span>
          <span class="btns">
            <button type="button" class="btn" onclick={onclose}>cancel <span class="k">esc</span></button>
            <button type="submit" class="btn danger" disabled={typed !== box.project}>remove</button>
          </span>
        </div>
      {:else if box.state.kind === 'removing'}
        {#each removalProgress(entry) as s (s.label)}
          <p class="step" class:done={s.mark === '✓'} class:now={s.mark === '…'}>
            <span class="mark">{s.mark}</span>{s.label}
          </p>
        {/each}
        <div class="dfoot">
          <span>{REMOVING_HINT}</span>
          <span class="btns"><button type="button" class="btn" onclick={onclose}>close</button></span>
        </div>
      {:else}
        <p class="err" role="alert">{box.state.message}</p>
        <div class="dfoot">
          <span></span>
          <span class="btns"><button type="button" class="btn" onclick={onclose}>close</button></span>
        </div>
      {/if}
    </form>
  </Pane>
</div>

<style>
  .line {
    padding-left: 16px;
  }
  .ask {
    display: flex;
    flex-direction: column;
    gap: 6px;
    color: var(--faint);
  }
  .step {
    color: var(--faint);
  }
  .step.done {
    color: var(--done);
  }
  .step.now {
    color: var(--text);
  }
  .mark {
    display: inline-block;
    width: 1.4em;
  }
</style>
