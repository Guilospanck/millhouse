<script lang="ts">
  import { thisComputer } from './computer'
  import { NO_READING, today, usageRows, usageTitle } from './usage'
  import type { Level } from './usage'
  import type { CostToday, UsageReading } from './types'

  let {
    reading,
    cost,
    now,
    compact = false,
    computer = thisComputer(),
  }: { reading: Partial<UsageReading> | null; cost: CostToday | null; now: number; compact?: boolean; computer?: string } = $props()

  const title = $derived(usageTitle(computer))

  const rows = $derived(usageRows(reading, now))
  const day = $derived(today(cost))
  const first = $derived(rows?.[0] ?? null)
  const vertical = $derived(`${first ? first.value : '--'} · ${day.total}`)
  const COLOR: Record<Level, string> = { ok: 'var(--you)', amber: 'var(--needs)', red: 'var(--fail)' }
</script>

{#if compact}
  <section class="vert" aria-label={title}><span class="vtext">{vertical}</span></section>
{:else}
<section aria-label={title}>
  <h3 class="title">{title}</h3>
  {#if rows}
    {#each rows as r (r.name)}
      <div class="row">
        <span class="name">{r.name}</span>
        <span
          class="bar"
          role="meter"
          aria-label="{r.name} used"
          aria-valuenow={Math.round(r.used * 100)}
          aria-valuemin="0"
          aria-valuemax="100"
        >
          <span class="fill" style:width="{Math.round(r.used * 100)}%" style:background={COLOR[r.level]}></span>
        </span>
        <span class="value">{r.value}</span>
        {#if r.age}<span class="age">{r.age}</span>{/if}
      </div>
    {/each}
  {:else}
    <p class="none">{NO_READING}</p>
  {/if}
  <div class="today" title="Claude usage is an estimate">
    <span>today</span>
    <span class="total">{day.total}</span>
    <span class="spark">{day.spark}</span>
  </div>
</section>
{/if}

<style>
  .vert {
    padding: 4px 0 6px;
    align-items: center;
  }
  .vtext {
    writing-mode: vertical-rl;
    transform: rotate(180deg);
    white-space: nowrap;
    color: var(--faint);
  }
  section {
    display: flex;
    flex-direction: column;
    gap: 1px;
    padding: 4px 8px 6px;
  }
  .title {
    margin: 0 0 2px;
    font: inherit;
    font-weight: normal;
    color: var(--faint);
  }
  .row,
  .today {
    display: flex;
    align-items: center;
    gap: 6px;
    white-space: nowrap;
    min-width: 0;
  }
  .name {
    flex: 0 0 10ch;
  }
  .value {
    flex: 0 0 4ch;
    text-align: right;
  }
  .bar {
    flex: 0 1 120px;
    min-width: 60px;
    height: 8px;
    display: block;
    background: repeating-linear-gradient(90deg, var(--faint-line) 0 2px, transparent 2px 4px);
  }
  .fill {
    display: block;
    height: 100%;
  }
  .age,
  .none {
    margin: 0;
    color: var(--faint);
  }
  .today .total {
    color: var(--bright);
    font-weight: 700;
  }
  .spark {
    color: var(--you);
    letter-spacing: -1px;
    min-width: 0;
    overflow: hidden;
  }
</style>
