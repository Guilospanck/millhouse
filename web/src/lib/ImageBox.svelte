<script lang="ts">
  import { onMount } from 'svelte'
  import Pane from './Pane.svelte'
  import Rich from './Rich.svelte'
  import { dialogFocus } from './dialog-focus'
  import { MAX_TYPED, armedLines, imageBody, imageHint, imageKey, imageTyped, label } from './image-box'
  import type { ImageBox, Out } from './image-box'

  let { box, onchange, onconfirm, onclose }: {
    box: ImageBox
    /** The box after a key of its own (scroll, a refused answer's reason). */
    onchange: (b: ImageBox) => void
    onconfirm: (answer: string) => void
    onclose: () => void
  } = $props()

  let root = $state<HTMLElement>()
  let body = $state<HTMLElement>()
  let field = $state<HTMLInputElement>()
  onMount(() => root?.focus())
  // Armed: the sandbox name's field takes the focus; back to the answers, the box has it.
  let wasArmed = false
  $effect(() => {
    const armed = box.phase.kind === 'armed'
    if (armed) field?.focus()
    else if (wasArmed) root?.focus()
    wasArmed = armed
  })

  function act(out: Out) {
    if (out.kind === 'close') onclose()
    else if (out.kind === 'confirm') onconfirm(out.answer)
  }

  /** A choice's button: the same as its key. */
  function pick(key: string) {
    const r = imageKey(box, key)
    if (r.box !== box) onchange(r.box)
    act(r.out)
  }

  function keydown(e: KeyboardEvent) {
    if (e.ctrlKey || e.metaKey || e.altKey) return
    if ((e.key === 'Enter' || e.key === ' ') && (e.target as HTMLElement).closest('button')) return
    // The name field types by itself; only enter and escape are the box's.
    if (box.phase.kind === 'armed' && e.target === field && e.key !== 'Enter' && e.key !== 'Escape') return
    e.preventDefault()
    e.stopPropagation()
    const r = imageKey(box, e.key)
    if (r.box.scroll !== box.scroll) body?.scrollBy({ top: (r.box.scroll - box.scroll) * 18 })
    if (r.box !== box) onchange(r.box)
    act(r.out)
  }

  const lines = $derived(imageBody(box))
</script>

<div class="scrim" role="presentation" onclick={onclose}></div>
<div class="dlg wide">
  <Pane title={`new image for ${box.project}`} class="dlgp">
    {#snippet right()}esc{/snippet}
    <!-- svelte-ignore a11y_no_noninteractive_element_interactions, a11y_no_noninteractive_tabindex -->
    <div
      class="dlg-body"
      bind:this={root}
      role="dialog"
      aria-modal="true"
      aria-label={`New image for ${box.project}`}
      tabindex="0"
      use:dialogFocus
      onkeydown={keydown}
    >
      <div class="text" bind:this={body}>
        {#each lines as l, i (i)}<div class="line" style:padding-left={`${l.hang}ch`} style:text-indent={`-${l.hang}ch`}>{#each l.segs as s, j (j)}<span class={s.sty}>{s.text}</span>{:else}{' '}{/each}</div>{/each}
      </div>
      {#if box.error}<p class="err" role="alert"><Rich text={box.error} /></p>{/if}
      {#if box.phase.kind === 'armed'}
        {@const armed = armedLines(box)}
        <label class="ask err">
          {armed[0]}
          <input
            class="fld"
            bind:this={field}
            value={box.phase.typed}
            oninput={(e) => onchange(imageTyped(box, (e.target as HTMLInputElement).value))}
            maxlength={MAX_TYPED}
            class:wrong={box.phase.wrong}
            aria-invalid={box.phase.wrong}
            autocomplete="off"
            spellcheck="false"
          />
        </label>
        {#each armed.slice(2) as l, i (i)}<p class="err" role="alert">{l}</p>{/each}
        <div class="dfoot">
          <span class="hintline">{imageHint(box)}</span>
          <span class="btns">
            <button type="button" class="btn" onclick={() => pick('Escape')}>back <span class="k">esc</span></button>
            <button type="button" class="btn go danger" disabled={box.phase.kind !== 'armed' || box.sandbox === '' || box.phase.typed !== box.sandbox} onclick={() => pick('Enter')}
              >{label('delete and recreate')} <span class="k">enter</span></button
            >
          </span>
        </div>
      {:else if box.phase.kind === 'sent'}
        {#each box.phase.lines as l, i (i)}<p class="line">{l}</p>{/each}
        <div class="dfoot">
          <span>any key closes</span>
          <span class="btns"><button type="button" class="btn" onclick={onclose}>close</button></span>
        </div>
      {:else}
        <div class="dfoot">
          <span class="hintline">{box.phase.kind === 'sending' ? `sending ${box.phase.answer}…` : imageHint(box)}</span>
          <span class="btns">
            <button type="button" class="btn" onclick={onclose}>close <span class="k">esc</span></button>
            {#each box.choices as c (c.answer)}
              <button
                type="button"
                class="btn"
                class:go={c.answer !== 'run without it'}
                class:danger={c.answer === 'delete and recreate'}
                disabled={box.phase.kind !== 'choosing' || c.refused !== null}
                title={c.refused ?? undefined}
                onclick={() => pick(c.key)}
              >{label(c.answer)} <span class="k">{c.key}</span></button>
            {/each}
          </span>
        </div>
      {/if}
    </div>
  </Pane>
</div>

<style>
  .text {
    max-height: 60vh;
    overflow-y: auto;
    font-family: var(--mono, monospace);
  }
  /* a row is its pieces as they are (spaces kept); a wrapped row hangs under the text (padding and a negative indent) */
  .line {
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    margin: 0;
    min-height: 1.45em;
  }
  .bright {
    color: var(--bright, inherit);
    font-weight: bold;
  }
  .faint {
    color: var(--faint);
  }
  .failed,
  .err {
    color: var(--fail, #d55);
  }
  /* Dockerfile: instruction keywords (the accent of the terminal app: --you), strings (--code) */
  .keyword {
    color: var(--you);
    font-weight: bold;
  }
  .str {
    color: var(--code);
  }
</style>
