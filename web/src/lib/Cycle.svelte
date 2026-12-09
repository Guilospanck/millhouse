<script lang="ts">
  import { cycleStep } from './cycle'

  let {
    values,
    value = $bindable(),
    label,
    segmented = false,
    labels = {},
    onchange,
  }: {
    values: readonly string[]
    value: string
    label: string
    segmented?: boolean
    labels?: Record<string, string>
    onchange?: (v: string) => void
  } = $props()

  const text = (v: string) => labels[v] ?? v
  let root: HTMLElement | undefined = $state()

  function pick(v: string) {
    value = v
    onchange?.(v)
  }
  function step(dir: 1 | -1) {
    pick(cycleStep(values, value, dir))
  }
  function onkey(e: KeyboardEvent) {
    if (e.key !== 'ArrowLeft' && e.key !== 'ArrowRight') return
    e.preventDefault()
    e.stopPropagation()
    step(e.key === 'ArrowRight' ? 1 : -1)
    if (segmented) {
      queueMicrotask(() => root?.querySelector<HTMLElement>('[aria-checked="true"]')?.focus())
    }
  }
</script>

{#if segmented}
  <!-- svelte-ignore a11y_interactive_supports_focus -->
  <div class="seg" role="radiogroup" aria-label={label} bind:this={root} onkeydown={onkey}>
    {#each values as v, i (v)}
      <button
        type="button"
        role="radio"
        aria-checked={v === value}
        tabindex={v === value || (!values.includes(value) && i === 0) ? 0 : -1}
        class:on={v === value}
        onclick={() => pick(v)}>{text(v)}</button
      >
    {/each}
  </div>
{:else}
  <!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions -->
  <div class="cycle" role="group" tabindex="0" aria-label={label} onkeydown={onkey}>
    <button type="button" tabindex="-1" aria-label="previous {label}" onclick={() => step(-1)}>‹</button>
    <span class="list">
      {#each values as v, i (v)}{#if i > 0}<span class="sep"> · </span>{/if}<span class:cur={v === value}>{text(v)}</span>{/each}
    </span>
    <button type="button" tabindex="-1" aria-label="next {label}" onclick={() => step(1)}>›</button>
    <span class="hint">←→ change</span>
  </div>
{/if}

<style>
  .cycle,
  .seg {
    display: inline-flex;
    align-items: center;
    gap: 0.5rem;
    font-family: var(--mono);
  }
  .cycle button {
    color: var(--focus);
    padding: 0 0.25rem;
  }
  .list {
    color: var(--faint);
  }
  .cur {
    color: var(--bright);
    font-weight: bold;
  }
  .hint {
    color: var(--faint);
  }
  .seg {
    display: flex;
    max-width: 100%;
    gap: 0;
    border: 1px solid var(--faint-line);
  }
  .seg button {
    flex: 1 1 auto;
    min-width: 0;
    color: var(--text);
    padding: 0.15rem 0.35rem;
  }
  .seg button.on {
    color: var(--bright);
    background: var(--sel);
  }
</style>
