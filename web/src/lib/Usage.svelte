<script lang="ts">
  import { NO_READING, today, USAGE_TITLE, usageRows } from './usage'
  import type { Level } from './usage'
  import type { CostToday, UsageReading } from './types'

  let {
    reading,
    cost,
    now,
  }: { reading: Partial<UsageReading> | null; cost: CostToday | null; now: number } = $props()

  const rows = $derived(usageRows(reading, now))
  const day = $derived(today(cost))
  const COLOR: Record<Level, string> = { ok: 'var(--add)', amber: '#f79009', red: '#b42318' }
</script>

<section aria-label={USAGE_TITLE}>
  <h3>{USAGE_TITLE}</h3>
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

<style>
  section {
    display: flex;
    flex-direction: column;
    gap: 0.45rem;
    border-top: 1px solid var(--border);
    padding-top: 0.7rem;
  }
  h3 {
    margin: 0;
    font-size: 0.8rem;
    text-transform: uppercase;
    letter-spacing: 0.04em;
    color: var(--muted);
  }
  .row {
    display: flex;
    align-items: center;
    gap: 0.45rem;
    font-size: 0.78rem;
  }
  .name {
    min-width: 2.6rem;
  }
  .bar {
    flex: 1;
    min-width: auto;
    height: 6px;
    border-radius: 3px;
    background: var(--border);
    overflow: hidden;
    display: block;
  }
  .fill {
    display: block;
    height: 100%;
  }
  .value {
    font-family: ui-monospace, monospace;
    min-width: 2.4rem;
    text-align: right;
  }
  .age {
    color: var(--muted);
  }
  .none {
    margin: 0;
    font-size: 0.78rem;
    color: var(--muted);
  }
  .today {
    display: flex;
    align-items: baseline;
    gap: 0.5rem;
    font-size: 0.78rem;
  }
  .total {
    font-family: ui-monospace, monospace;
    font-weight: 600;
  }
  .spark {
    font-family: ui-monospace, monospace;
    color: var(--accent);
    letter-spacing: -0.05em;
    min-width: 0;
    overflow: hidden;
    white-space: nowrap;
  }
</style>
