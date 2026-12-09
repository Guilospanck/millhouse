<script lang="ts">
  import { budget, planRows, playbookLine, tryLine } from './plan'
  import type { StepState } from './plan'
  import type { Level } from './usage'
  import type { RunnerStep, Status, TicketPlan } from './types'

  let { plan, entry, status }: { plan: TicketPlan | null; entry: RunnerStep | null; status: Status } = $props()

  const COLOR: Record<Level, string> = { ok: 'var(--add)', amber: '#f79009', red: '#b42318' }
  const GLYPH: Record<StepState, string> = { done: '✓', running: '●', not_started: '·' }
  const GLYPH_COLOR: Record<StepState, string> = {
    done: 'var(--add)',
    running: 'var(--accent)',
    not_started: 'var(--muted)',
  }

  const rows = $derived(plan ? planRows(plan, entry, status) : [])
  const tryText = $derived(tryLine(entry, plan))
  const bar = $derived(budget(plan, entry?.spent_usd ?? null))
</script>

{#if plan}
  <section aria-label="Plan">
    <h3>Plan</h3>
    <dl>
      <dt>playbook</dt>
      <dd class="mono">{playbookLine(plan)}</dd>
      {#if tryText}
        <dt>try</dt>
        <dd class="mono">{tryText}</dd>
      {/if}
      {#if bar}
        <dt>budget</dt>
        <dd class="budget">
          <span
            class="bar"
            role="meter"
            aria-valuemin="0"
            aria-valuemax="100"
            aria-valuenow={Math.round(Math.min(bar.used, 1) * 100)}
            aria-label="budget used"
          >
            <span class="fill" style:width="{Math.round(Math.min(bar.used, 1) * 100)}%" style:background={COLOR[bar.level]}></span>
          </span>
          <span class="mono small">{bar.text}</span>
        </dd>
      {/if}
    </dl>
    {#if rows.length > 0}
      <ol aria-label="Steps">
        {#each rows as r (r.index)}
          <li>
            <span class="glyph mono" style:color={GLYPH_COLOR[r.state]}>{GLYPH[r.state]}</span>
            <span class="num mono">{r.index}</span>
            <span class="name" class:running={r.state === 'running'} class:rest={r.state === 'not_started'}>{r.name}</span>
            <span class="kind">{r.kind}</span>
          </li>
        {/each}
      </ol>
    {/if}
  </section>
{/if}

<style>
  section {
    display: flex;
    flex-direction: column;
    gap: 0.6rem;
  }
  h3 {
    margin: 0;
    font-size: 0.8rem;
    text-transform: uppercase;
    letter-spacing: 0.04em;
    color: var(--muted);
  }
  dl {
    display: grid;
    grid-template-columns: 5rem 1fr;
    gap: 0.3rem 0.5rem;
    margin: 0;
    font-size: 0.85rem;
    align-items: center;
  }
  dt {
    color: var(--muted);
  }
  dd {
    margin: 0;
    overflow-wrap: anywhere;
  }
  .mono {
    font-family: ui-monospace, monospace;
  }
  .small {
    font-size: 0.8rem;
  }
  .budget {
    display: flex;
    gap: 0.5rem;
    align-items: center;
  }
  .bar {
    flex: 1;
    height: 6px;
    display: block;
    overflow: hidden;
    border-radius: 3px;
    background: var(--border);
  }
  .fill {
    display: block;
    height: 100%;
  }
  ol {
    margin: 0;
    padding: 0.4rem 0 0;
    list-style: none;
    border-top: 1px solid var(--border);
  }
  li {
    display: flex;
    gap: 0.5rem;
    align-items: baseline;
    padding: 0.12rem 0;
    font-size: 0.85rem;
  }
  .glyph {
    width: 1rem;
    text-align: center;
  }
  .num {
    width: 1.2rem;
    color: var(--muted);
  }
  .name {
    flex: 1;
  }
  .name.running {
    font-weight: 600;
  }
  .name.rest {
    color: var(--muted);
  }
  .kind {
    font-size: 0.78rem;
    color: var(--muted);
  }
</style>
