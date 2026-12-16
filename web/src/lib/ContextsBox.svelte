<script lang="ts">
  import { onMount, tick } from 'svelte'
  import Pane from './Pane.svelte'
  import { dialogFocus } from './dialog-focus'
  import { ApiError, addContext, deleteContext, getContext, getContexts, putContext, putContextField } from './api'
  import { confirmDiscard } from './board'
  import {
    APPLIES_KEEP,
    APPLIES_NOW,
    CONTEXTS_NOTE,
    CONTEXT_ADDED,
    CONTEXT_NOT_SAVED,
    CONTEXT_REMOVED,
    CONTEXT_SAVED,
    CONTEXT_UNCHANGED,
    FIELDS,
    canRemove,
    contextsHint,
    fieldValue,
    inputText,
    removeQuestion,
    shown,
    usedBy,
    usedShort,
  } from './contexts'
  import { clean } from './project-actions'
  import { contextColor } from './theme'
  import { templateError } from './projects'
  import type { ContextsInfo } from './types'

  let { onclose, onflash }: { onclose: () => void; onflash: (t: string) => void } = $props()

  type Mode =
    | { kind: 'view' }
    | { kind: 'field'; error: string | null }
    | { kind: 'edit'; name: string; original: string; error: string | null }
    | { kind: 'add'; name: string }
    | { kind: 'remove'; name: string }

  let info = $state<ContextsInfo | null>(null)
  let at = $state(0)
  let details = $state(false)
  let field = $state(0)
  let mode = $state<Mode>({ kind: 'view' })
  let typed = $state('')
  let text = $state('')
  let template = $state('')
  let message = $state<string | null>(null)
  let busy = $state(false)
  let root = $state<HTMLElement>()
  let fieldInput = $state<HTMLInputElement>()

  const rows = $derived(info?.details ?? [])
  const cur = $derived(rows[at])
  const dirty = $derived(mode.kind === 'edit' && text !== mode.original)
  const canAdd = $derived((info?.available?.length ?? 0) > 0)
  const removable = $derived(canRemove(info, cur))
  const hint = $derived(contextsHint({ details, rows: rows.length, canAdd, canRemove: removable }))
  const errText = (e: unknown) => clean(e instanceof Error ? e.message : String(e))

  async function load(keep?: string) {
    try {
      const i = await getContexts()
      info = i
      const on = keep ?? rows[at]?.name
      const found = (i.details ?? []).findIndex((r) => r.name === on)
      at = found >= 0 ? found : 0
      if (found < 0) details = false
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

  async function startField(i: number) {
    if (!cur) return
    field = i
    typed = inputText(cur, i)
    mode = { kind: 'field', error: null }
    await tick()
    fieldInput?.focus()
  }

  function cancelField() {
    mode = { kind: 'view' }
    void tick().then(() => root?.focus())
  }

  async function saveField() {
    if (mode.kind !== 'field' || busy || !cur) return
    if (typed.trim() === inputText(cur, field)) return cancelField()
    const v = fieldValue(field, typed)
    if ('error' in v) {
      mode = { kind: 'field', error: v.error }
      return
    }
    busy = true
    const name = cur.name
    try {
      await putContextField(name, FIELDS[field].key, v.value)
      onflash(CONTEXT_SAVED(name))
      mode = { kind: 'view' }
      await load(name)
      root?.focus()
    } catch (e) {
      mode = { kind: 'field', error: errText(e) }
    } finally {
      busy = false
    }
  }

  function startAdd() {
    const name = info?.available?.[0]
    if (!name || !info) return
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
    if (cur && removable) mode = { kind: 'remove', name: cur.name }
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
      details = false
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
    if (mode.kind === 'edit' || mode.kind === 'add' || mode.kind === 'field') {
      if (e.key === 'Escape') {
        e.preventDefault()
        e.stopPropagation()
        if (mode.kind === 'edit') leaveEdit()
        else if (mode.kind === 'field') cancelField()
        else mode = { kind: 'view' }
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
    if (e.key === 'a' && (details || !canAdd)) return
    if (e.key === 'x' && !removable) return
    e.preventDefault()
    e.stopPropagation()
    message = null
    const down = e.key === 'j' || e.key === 'ArrowDown'
    const up = e.key === 'k' || e.key === 'ArrowUp'
    if (e.key === 'Escape' || e.key === 'q') {
      if (details) details = false
      else onclose()
    } else if (down || up) {
      if (details) field = Math.max(0, Math.min(field + (down ? 1 : -1), FIELDS.length - 1))
      else at = Math.max(0, Math.min(at + (down ? 1 : -1), rows.length - 1))
    } else if (e.key === 'e') void edit()
    else if (e.key === 'Enter') {
      if (details) void startField(field)
      else if (cur) {
        details = true
        field = 0
      }
    } else if (e.key === 'a') startAdd()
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
        <p class="faint">{APPLIES_NOW}</p>
        <p class="faint">{APPLIES_KEEP}</p>
        <div class="dfoot">
          <span class="hintline">{busy ? 'saving…' : 'save replaces only this table'}</span>
          <span class="btns">
            <button type="button" class="btn" onclick={leaveEdit}>cancel <span class="k">esc</span></button>
            <button type="button" class="btn go" disabled={busy} onclick={() => void save()}>save</button>
          </span>
        </div>
      {:else}
        <p class="faint">{CONTEXTS_NOTE}</p>
        {#if details && cur}
          <div class="rows" aria-label={`Settings of ${cur.name}`}>
            <div class="frow ro"><span class="lab">name</span><span class="val cname" style:color={contextColor(cur.name)}>{cur.name}</span></div>
            {#each FIELDS as f, i (f.key)}
              {#if mode.kind === 'field' && i === field}
                <div class="frow at">
                  <label class="lab" for="ctx-field">{f.label}</label>
                  <input
                    id="ctx-field"
                    class="fld"
                    spellcheck="false"
                    bind:this={fieldInput}
                    bind:value={typed}
                    onkeydown={(e) => {
                      if (e.key === 'Enter') {
                        e.preventDefault()
                        void saveField()
                      }
                    }}
                  />
                </div>
                {#if mode.error}<p class="note field-note" role="alert">{mode.error}</p>{/if}
                <p class="faint field-note">{f.help}</p>
                <div class="dfoot field-note">
                  <span class="hintline">{busy ? 'saving…' : 'enter saves · esc cancels'}</span>
                  <span class="btns">
                    <button type="button" class="btn" onclick={cancelField}>cancel <span class="k">esc</span></button>
                    <button type="button" class="btn go" disabled={busy} onclick={() => void saveField()}>save <span class="k">⏎</span></button>
                  </span>
                </div>
              {:else}
                <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
                <div class="frow edit" class:at={i === field} onclick={() => void startField(i)}>
                  <span class="lab">{i === field ? '>' : ' '} {f.label}</span><span class="val">{shown(cur, i)}</span>
                </div>
              {/if}
            {/each}
            <div class="frow ro"><span class="lab">used by</span><span class="val">{usedBy(cur)}</span></div>
            <div class="frow ro"><span class="lab">saved in</span><span class="val">{info?.config_path ?? ''}</span></div>
          </div>
          <p class="faint">{APPLIES_NOW}</p>
          <p class="faint">{APPLIES_KEEP}</p>
        {:else}
          <div class="rows" role="listbox" tabindex="-1" aria-label="Contexts">
            {#each rows as r, i (r.name)}
              <!-- svelte-ignore a11y_click_events_have_key_events -->
              <div class="row" class:at={i === at} role="option" tabindex="-1" aria-selected={i === at} onclick={() => ((at = i), (details = true), (field = 0))}>
                <span class="mark">{i === at ? '> ' : '  '}</span><span class="cname" style:color={contextColor(r.name)}>{r.name}</span><span class="faint used">{'  '}{usedShort(r)}</span>
              </div>
            {/each}
            {#if info && rows.length === 0}<p class="faint">no contexts in the config</p>{/if}
          </div>
        {/if}
        {#if message}<p class="note" role="alert">{message}</p>{/if}
        {#if mode.kind === 'add'}
          <p class="faint">clone URL for the new <span class="cname" style:color={contextColor(mode.name)}>{mode.name}</span> context</p>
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
        {:else if mode.kind === 'view'}
          <div class="dfoot">
            <span class="hintline">{hint}</span>
            <span class="btns">
              {#if details}
                <button type="button" class="btn" onclick={() => (details = false)}>back <span class="k">esc</span></button>
              {/if}
              <button type="button" class="btn" disabled={rows.length === 0 || busy} onclick={() => void edit()}>edit as text <span class="k">e</span></button>
              {#if canAdd && !details}<button type="button" class="btn" onclick={startAdd}>add <span class="k">a</span></button>{/if}
              {#if removable}<button type="button" class="btn" onclick={startRemove}>remove <span class="k">x</span></button>{/if}
              {#if !details}<button type="button" class="btn" onclick={onclose}>close <span class="k">esc</span></button>{/if}
            </span>
          </div>
        {/if}
      {/if}
    </div>
  </Pane>
</div>

<style>
  .row,
  .frow {
    padding: 2px 6px;
    font-family: var(--mono, monospace);
    outline: none;
  }
  .row {
    cursor: pointer;
    display: flex;
    white-space: pre;
  }
  .row .mark {
    font-weight: 700;
    color: var(--bright, inherit);
    flex: none;
  }
  .row .used {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .cname {
    font-weight: 700;
    flex: none;
  }
  .frow.ro .val.cname {
    font-weight: 700;
  }
  .row.at,
  .frow.at {
    background: var(--hover, rgb(128 128 128 / 0.18));
    color: var(--bright, inherit);
  }
  .frow {
    display: flex;
    gap: 8px;
    align-items: baseline;
  }
  .frow.edit {
    cursor: pointer;
  }
  .frow .lab {
    flex: 0 0 14ch;
    white-space: pre;
    color: var(--faint);
  }
  .frow .val {
    flex: 1;
    min-width: 0;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  .frow.ro .val {
    color: var(--faint);
  }
  .frow .fld {
    flex: 1;
    min-width: 0;
  }
  .field-note {
    margin: 0 0 0 calc(14ch + 14px);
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
