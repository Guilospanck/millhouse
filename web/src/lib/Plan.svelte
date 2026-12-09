<script lang="ts">
  import { budget, planRows, tryLine } from './plan'
  import type { StepState } from './plan'
  import Pane from './Pane.svelte'
  import type { Level } from './usage'
  import type { RunnerStep, Status, TicketPlan } from './types'

  let { plan, entry, status }: { plan: TicketPlan | null; entry: RunnerStep | null; status: Status } = $props()

  const COLOR: Record<Level, string> = { ok: 'var(--done)', amber: 'var(--needs)', red: 'var(--fail)' }
  const GLYPH: Record<StepState, string> = { done: '✓', running: '●', not_started: '·' }
  const GLYPH_COLOR: Record<StepState, string> = {
    done: 'var(--done)',
    running: 'var(--work)',
    not_started: 'var(--faint)',
  }

  const rows = $derived(plan ? planRows(plan, entry, status) : [])
  const tryText = $derived(tryLine(entry, plan))
  const bar = $derived(budget(plan, entry?.spent_usd ?? null))
</script>

{#if plan}
  <Pane title="plan">
    {#snippet right()}{plan.files.length > 0 ? plan.files.join(', ') : 'built-in'}{/snippet}
    <div class="in">
      {#if tryText || bar}
        <dl>
          {#if tryText}
            <dt>try</dt>
            <dd>{tryText}</dd>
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
              <span class="small">{bar.text}</span>
            </dd>
          {/if}
        </dl>
      {/if}
      {#if rows.length > 0}
        <ol aria-label="Steps">
          {#each rows as r (r.index)}
            <li>
              <span class="glyph" style:color={GLYPH_COLOR[r.state]}>{GLYPH[r.state]}</span>
              <span class="name" class:running={r.state === 'running'} class:rest={r.state === 'not_started'}>{r.name}</span>
              <span class="kind">{r.kind}</span>
            </li>
          {/each}
        </ol>
      {/if}
    </div>
  </Pane>
{/if}

<style>
  .in {
    padding: 14px 12px 10px;
  }
  dl {
    display: grid;
    grid-template-columns: 110px minmax(0, 1fr);
    gap: 4px 10px;
    margin: 0 0 6px;
    align-items: center;
  }
  dt {
    color: var(--faint);
  }
  dd {
    margin: 0;
    overflow-wrap: anywhere;
  }
  .small {
    font-size: 12px;
  }
  .budget {
    display: flex;
    gap: 8px;
    align-items: center;
  }
  .bar {
    flex: 1;
    height: 6px;
    display: block;
    overflow: hidden;
    border-radius: 3px;
    background: var(--frame);
  }
  .fill {
    display: block;
    height: 100%;
  }
  ol {
    margin: 0;
    padding: 0;
    list-style: none;
  }
  li {
    display: flex;
    gap: 10px;
    align-items: baseline;
    padding: 2px 0;
  }
  .glyph {
    width: 12px;
    text-align: center;
  }
  .name {
    min-width: 70px;
    color: var(--bright);
  }
  .name.running {
    font-weight: 700;
  }
  .name.rest {
    color: var(--text);
  }
  .kind {
    flex: 1;
    min-width: 0;
    color: var(--faint);
    overflow-wrap: anywhere;
  }
</style>
