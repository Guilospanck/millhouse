<script lang="ts">
  import { filterItems, matchParts, pickerHeader, pickerKey } from './picker'
  import type { PickItem } from './picker'

  let {
    value = $bindable(),
    items,
    noun,
    label,
    filter = true,
    newLabel,
    onnew,
    onpick,
    placeholder = '',
    open = $bindable(false),
  }: {
    value: string
    items: PickItem[]
    noun: string
    label: string
    filter?: boolean
    newLabel?: string
    onnew?: (query: string) => void
    onpick?: (value: string) => void
    placeholder?: string
    /** Whether the list is showing. */
    open?: boolean
  } = $props()

  const uid = $props.id()
  let query = $state('')
  let active = $state(0)

  const shown = $derived(filter ? filterItems(items, query) : items)
  // The `+ new` row is offered for a name no item has, only while typing.
  const typed = $derived(query.trim())
  const offerNew = $derived(
    filter && onnew !== undefined && typed !== '' && !items.some((i) => i.label.toLowerCase() === typed.toLowerCase()),
  )
  const rows = $derived(shown.length + (offerNew ? 1 : 0))
  const current = $derived(items.find((i) => i.value === value))
  const shownText = $derived(filter ? value : (current?.label ?? value))

  function show() {
    if (open) return
    query = ''
    const at = shown.findIndex((i) => i.value === value)
    active = at < 0 ? 0 : at
    open = true
  }

  function pick(index: number) {
    if (index < shown.length) {
      value = shown[index].value
      onpick?.(value)
    } else if (offerNew) {
      onnew?.(typed)
    }
    open = false
  }

  function onkeydown(e: KeyboardEvent) {
    const step = pickerKey(e.key, { open, active, rows })
    if (step === null) return
    e.preventDefault()
    e.stopPropagation()
    if (step.kind === 'open') show()
    else if (step.kind === 'move') active = step.active
    else if (step.kind === 'pick') pick(step.index)
    else open = false
  }

  function oninput(e: Event & { currentTarget: HTMLInputElement }) {
    if (!filter) return
    value = e.currentTarget.value
    query = value
    active = 0
    open = true
  }
</script>

<div class="picker">
  <div class="box">
  <input
    class="field"
    role="combobox"
    aria-label={label}
    aria-expanded={open}
    aria-controls="{uid}-list"
    aria-autocomplete={filter ? 'list' : 'none'}
    aria-activedescendant={open && active < rows ? `${uid}-row-${active}` : undefined}
    autocomplete="off"
    spellcheck="false"
    {placeholder}
    readonly={!filter}
    value={shownText}
    onfocus={show}
    onclick={show}
    onblur={() => (open = false)}
    {onkeydown}
    {oninput}
  />
  <span class="caret" aria-hidden="true">▾</span>
  </div>
  {#if open}
    <div class="list">
      <div class="head">{pickerHeader(shown.length, items.length, noun, query)}</div>
      <div id="{uid}-list" role="listbox" aria-label={noun}>
        {#each shown as item, i (item.value)}
          <!-- svelte-ignore a11y_click_events_have_key_events -->
          <div
            id="{uid}-row-{i}"
            role="option"
            tabindex="-1"
            aria-selected={i === active}
            class="row"
            class:on={i === active}
            onmousedown={(e) => {
              e.preventDefault()
              pick(i)
            }}
            onclick={() => pick(i)}
            onmouseenter={() => (active = i)}
          >
            {#if item.dot}<span class="dot" style:color={item.dot}>●</span>{/if}
            {#if item.tile}<span class="tile" style:background={item.tile.color}>{item.tile.letter}</span>{/if}
            <span class="name" title={item.label}
              >{#each matchParts(item.label, filter ? query : '') as p}{#if p.hit}<u>{p.text}</u>{:else}{p.text}{/if}{/each}</span
            >
            {#each item.marks ?? [] as m (m.glyph)}<span class="mark {m.tone}">{m.glyph}{m.n}</span>{/each}
            <span class="detail" title={item.detail ?? undefined}>{item.detail ?? ''}{#if item.recent}<span class="recent"> recent</span>{/if}</span>
          </div>
        {/each}
        {#if offerNew}
          <!-- svelte-ignore a11y_click_events_have_key_events -->
          <div
            id="{uid}-row-{shown.length}"
            role="option"
            tabindex="-1"
            aria-selected={active === shown.length}
            class="row new"
            class:on={active === shown.length}
            onmousedown={(e) => {
              e.preventDefault()
              pick(shown.length)
            }}
            onclick={() => pick(shown.length)}
            onmouseenter={() => (active = shown.length)}
          >
            <span class="plus">+</span>
            <span class="name">{newLabel ?? 'new'} “{typed}”</span>
          </div>
        {/if}
      </div>
      <div class="foot"><kbd>↑↓</kbd> move · <kbd>enter</kbd> pick · <kbd>esc</kbd> close</div>
    </div>
  {/if}
</div>

<style>
  .picker {
    display: block;
  }
  .field {
    width: 100%;
    box-sizing: border-box;
    font: inherit;
    color: var(--bright);
    background: var(--bg);
    border: 1px solid var(--frame);
    border-radius: 4px;
    padding: 0.4rem 1.6rem 0.4rem 0.5rem;
    cursor: text;
  }
  .field[readonly] {
    cursor: pointer;
  }
  .field:focus {
    border-color: var(--focus);
  }
  .caret {
    position: absolute;
    right: 0.5rem;
    top: 50%;
    transform: translateY(-50%);
    color: var(--faint);
    pointer-events: none;
  }
  .box {
    position: relative;
  }
  /* In the flow: the fields below move down while the list is open (A2). */
  .list {
    margin-top: 2px;
    box-sizing: border-box;
    background: var(--bg);
    border: 1px solid var(--focus);
    border-radius: 4px;
    box-shadow: 0 6px 18px rgba(0, 0, 0, 0.6);
    color: var(--text);
  }
  .head {
    padding: 0.2rem 0.5rem;
    color: var(--bright);
    font-weight: 700;
  }
  .row {
    display: flex;
    align-items: center;
    gap: 0.5rem;
    padding: 0.2rem 0.5rem 0.2rem calc(0.5rem - 3px);
    border-left: 3px solid transparent;
    cursor: pointer;
    min-width: 0;
  }
  .row.on {
    background: var(--sel);
    border-left-color: var(--you);
    color: var(--bright);
  }
  .name {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .name u {
    color: var(--bright);
    text-decoration: underline;
  }
  .dot {
    flex: none;
  }
  .mark.needs {
    color: var(--needs);
  }
  .mark.work {
    color: var(--work);
  }
  .mark.fail {
    color: var(--fail);
  }
  .detail {
    margin-left: auto;
    padding-left: 0.5rem;
    color: var(--faint);
    white-space: nowrap;
  }
  .row.new {
    border-top: 1px solid var(--frame);
    color: var(--faint);
  }
  .row.new.on {
    color: var(--bright);
  }
  .plus {
    color: var(--faint);
    width: 18px;
    text-align: center;
  }
  .foot {
    padding: 0.25rem 0.5rem;
    border-top: 1px solid var(--frame);
    color: var(--faint);
  }
</style>
