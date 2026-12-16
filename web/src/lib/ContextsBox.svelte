<script lang="ts">
  import { onMount } from 'svelte'
  import Pane from './Pane.svelte'
  import { dialogFocus } from './dialog-focus'
  import { ApiError, addContext, deleteContext, getContext, getContexts, putContext } from './api'
  import { confirmDiscard } from './board'
  import {
    CONTEXTS_HINT,
    CONTEXT_ADDED,
    CONTEXT_NOT_SAVED,
    CONTEXT_REMOVED,
    CONTEXT_SAVED,
    CONTEXT_UNCHANGED,
    detailLines,
    removeBlock,
    removeQuestion,
  } from './contexts'
  import { clean } from './project-actions'
  import { templateError } from './projects'
  import type { ContextsInfo } from './types'

  let { onclose, onflash }: { onclose: () => void; onflash: (t: string) => void } = $props()

  type Mode =
    | { kind: 'view' }
    | { kind: 'edit'; name: string; original: string; error: string | null }
    | { kind: 'add'; name: string }
    | { kind: 'remove'; name: string }

  let info = $state<ContextsInfo | null>(null)
  let at = $state(0)
  let mode = $state<Mode>({ kind: 'view' })
  let text = $state('')
  let template = $state('')
  let message = $state<string | null>(null)
  let busy = $state(false)
  let root = $state<HTMLElement>()

  const rows = $derived(info?.details ?? [])
  const dirty = $derived(mode.kind === 'edit' && text !== mode.original)
  const errText = (e: unknown) => clean(e instanceof Error ? e.message : String(e))

  async function load(keep?: string) {
    try {
      const i = await getContexts()
      info = i
      const on = keep ?? rows[at]?.name
      const found = (i.details ?? []).findIndex((r) => r.name === on)
      at = found >= 0 ? found : 0
    } catch (e) {
      onflash(errText(e))
      onclose()
    }
  }
  onMount(() => void load())

  async function edit() {
    const r = rows[at]
    if (!r || busy) return
    busy = true
    message = null
    try {
      const v = await getContext(r.name)
      if (!v.editable) {
        message = `[contexts.${r.name}] is not its own table in config.toml: edit it there by hand`
        return
      }
      text = v.text
      mode = { kind: 'edit', name: r.name, original: v.text, error: null }
    } catch (e) {
      message = errText(e)
    } finally {
      busy = false
    }
  }

  async function save() {
    if (mode.kind !== 'edit' || busy) return
    const m = mode
    if (!dirty) {
      onflash(CONTEXT_UNCHANGED)
      mode = { kind: 'view' }
      return
    }
    busy = true
    try {
      await putContext(m.name, text)
      onflash(CONTEXT_SAVED(m.name))
      mode = { kind: 'view' }
      message = null
      await load(m.name)
    } catch (e) {
      const msg = errText(e)
      mode = { ...m, error: msg }
      if (!(e instanceof ApiError && e.status === 422)) onflash(msg)
    } finally {
      busy = false
    }
  }

  function leaveEdit() {
    if (confirmDiscard(dirty)) mode = { kind: 'view' }
  }

  function startAdd() {
    const name = info?.available?.[0]
    if (!name || !info) {
      message = 'personal and work are both in the config'
      return
    }
    template = info.default_template
    mode = { kind: 'add', name }
  }

  async function add() {
    if (mode.kind !== 'add' || busy) return
    const bad = templateError(template)
    if (bad) {
      message = bad
      return
    }
    const name = mode.name
    busy = true
    try {
      await addContext(name, template.trim())
      onflash(CONTEXT_ADDED(name))
      mode = { kind: 'view' }
      message = null
      await load(name)
    } catch (e) {
      message = errText(e)
    } finally {
      busy = false
    }
  }

  function startRemove() {
    const r = rows[at]
    if (!r) return
    const why = removeBlock(r)
    if (why) message = why
    else mode = { kind: 'remove', name: r.name }
  }

  async function remove() {
    if (mode.kind !== 'remove' || busy) return
    const name = mode.name
    busy = true
    try {
      await deleteContext(name)
      onflash(CONTEXT_REMOVED(name))
      mode = { kind: 'view' }
      message = null
      await load()
    } catch (e) {
      mode = { kind: 'view' }
      message = errText(e)
    } finally {
      busy = false
    }
  }

  function keydown(e: KeyboardEvent) {
    if (e.ctrlKey || e.metaKey || e.altKey) return
    const inField = (e.target as HTMLElement).closest('textarea, input') !== null
    if (mode.kind === 'edit') {
      if (e.key === 'Escape') {
        e.preventDefault()
        e.stopPropagation()
        leaveEdit()
      }
      return
    }
    if (mode.kind === 'add') {
      if (e.key === 'Escape') {
        e.preventDefault()
        e.stopPropagation()
        mode = { kind: 'view' }
      }
      return
    }
    if ((e.key === 'Enter' || e.key === ' ') && (e.target as HTMLElement).closest('button')) return
    if (inField) return
    if (mode.kind === 'remove') {
      e.preventDefault()
      e.stopPropagation()
      if (e.key === 'y') void remove()
      else mode = { kind: 'view' }
      return
    }
    if (!['Escape', 'q', 'j', 'k', 'ArrowDown', 'ArrowUp', 'e', 'Enter', 'a', 'x'].includes(e.key)) return
    e.preventDefault()
    e.stopPropagation()
    message = null
    if (e.key === 'Escape' || e.key === 'q') onclose()
    else if (e.key === 'j' || e.key === 'ArrowDown') at = Math.min(at + 1, rows.length - 1)
    else if (e.key === 'k' || e.key === 'ArrowUp') at = Math.max(at - 1, 0)
    else if (e.key === 'e' || e.key === 'Enter') void edit()
    else if (e.key === 'a') startAdd()
    else if (e.key === 'x') startRemove()
  }
</script>

<div class="scrim" role="presentation" onclick={() => (mode.kind === 'edit' ? leaveEdit() : onclose())}></div>
<div class="dlg narrow">
  <Pane title="contexts" class="dlgp">
    {#snippet right()}esc{/snippet}
    <!-- svelte-ignore a11y_no_noninteractive_element_interactions, a11y_no_noninteractive_tabindex -->
    <div class="dlg-body" bind:this={root} role="dialog" aria-modal="true" aria-label="Contexts" tabindex="0" use:dialogFocus onkeydown={keydown}>
      {#if mode.kind === 'edit'}
        <p class="faint">[contexts.{mode.name}] in config.toml</p>
        {#if mode.error}
          <div class="banner" role="alert">
            <div class="title">{CONTEXT_NOT_SAVED}</div>
            <pre>{mode.error}</pre>
          </div>
        {/if}
        <textarea class="fld ta" spellcheck="false" aria-label={`Table of context ${mode.name}`} bind:value={text}></textarea>
        {#if info?.applies}<p class="faint">{info.applies}</p>{/if}
        <div class="dfoot">
          <span class="hintline">{busy ? 'saving…' : 'save replaces only this table'}</span>
          <span class="btns">
            <button type="button" class="btn" onclick={leaveEdit}>cancel <span class="k">esc</span></button>
            <button type="button" class="btn go" disabled={busy} onclick={() => void save()}>save</button>
          </span>
        </div>
      {:else}
        <div class="rows" role="listbox" tabindex="-1" aria-label="Contexts">
          {#each rows as r, i (r.name)}
            <!-- svelte-ignore a11y_click_events_have_key_events -->
            <div class="row" class:at={i === at} role="option" tabindex="-1" aria-selected={i === at} onclick={() => (at = i)}>
              <div class="name">{i === at ? '>' : ' '} {r.name}</div>
              {#if i === at}
                {#each detailLines(r) as d, j (j)}<div class="detail">{d}</div>{/each}
              {/if}
            </div>
          {/each}
          {#if info && rows.length === 0}<p class="faint">no contexts in the config</p>{/if}
        </div>
        {#if info}<p class="faint">config: {info.config_path}</p>{/if}
        {#if info?.applies}<p class="faint">{info.applies}</p>{/if}
        {#if message}<p class="note" role="alert">{message}</p>{/if}
        {#if mode.kind === 'add'}
          <p class="faint">clone URL for the new {mode.name} context</p>
          <label class="row2"><span class="lab">url</span><input class="fld" aria-label="Clone URL of the new context" bind:value={template} onkeydown={(e) => e.key === 'Enter' && (e.preventDefault(), void add())} /></label>
          <div class="dfoot">
            <span class="hintline">enter adds it · esc cancels</span>
            <span class="btns">
              <button type="button" class="btn" onclick={() => (mode = { kind: 'view' })}>cancel <span class="k">esc</span></button>
              <button type="button" class="btn go" disabled={busy} onclick={() => void add()}>add <span class="k">⏎</span></button>
            </span>
          </div>
        {:else if mode.kind === 'remove'}
          <p class="note">{removeQuestion(mode.name)} y/n</p>
          <div class="dfoot">
            <span></span>
            <span class="btns">
              <button type="button" class="btn" onclick={() => (mode = { kind: 'view' })}>no <span class="k">n</span></button>
              <button type="button" class="btn go" disabled={busy} onclick={() => void remove()}>remove <span class="k">y</span></button>
            </span>
          </div>
        {:else}
          <div class="dfoot">
            <span class="hintline">{CONTEXTS_HINT}</span>
            <span class="btns">
              <button type="button" class="btn" disabled={rows.length === 0 || busy} onclick={() => void edit()}>edit <span class="k">e</span></button>
              <button type="button" class="btn" onclick={startAdd}>add <span class="k">a</span></button>
              <button type="button" class="btn" disabled={rows.length === 0} onclick={startRemove}>remove <span class="k">x</span></button>
              <button type="button" class="btn" onclick={onclose}>close <span class="k">esc</span></button>
            </span>
          </div>
        {/if}
      {/if}
    </div>
  </Pane>
</div>

<style>
  .row {
    padding: 2px 6px;
    font-family: var(--mono, monospace);
    cursor: pointer;
    outline: none;
  }
  .row.at {
    background: var(--hover, rgb(128 128 128 / 0.18));
    color: var(--bright, inherit);
  }
  .detail {
    padding-left: 16px;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  .row2 {
    display: flex;
    gap: 8px;
    align-items: center;
  }
  .row2 .fld {
    flex: 1;
  }
  .faint {
    color: var(--faint);
    margin: 0;
  }
  .note {
    color: var(--needs);
    margin: 0;
  }
  .ta {
    font-family: var(--mono, monospace);
    line-height: 1.45;
    resize: vertical;
    min-height: 14rem;
    padding: 8px 10px;
  }
  .banner {
    border: 1px solid var(--fail);
    border-radius: 6px;
    padding: 8px 12px;
  }
  .title {
    font-weight: 700;
    color: var(--fail);
  }
  pre {
    margin: 0;
    font-family: var(--mono, monospace);
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
</style>
