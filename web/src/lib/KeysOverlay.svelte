<script lang="ts">
  import { dialogFocus } from './dialog-focus'
  import { helpFor } from './keymap'

  let {
    mac,
    singleKeys,
    onsinglekeys,
    onclose,
  }: {
    mac: boolean
    singleKeys: boolean
    onsinglekeys: (on: boolean) => void
    onclose: () => void
  } = $props()

  const rows = $derived(helpFor(mac))
  /** Three columns of equal length, read down. */
  const columns = $derived.by(() => {
    const per = Math.ceil(rows.length / 3)
    return [0, 1, 2].map((i) => rows.slice(i * per, (i + 1) * per))
  })
</script>

<div class="backdrop" role="presentation" onclick={onclose}></div>
<div class="panel" role="dialog" aria-modal="true" aria-label="Keys" tabindex="-1" use:dialogFocus>
  <h2>Keys</h2>
  <div class="cols">
    {#each columns as col}
      <dl>
        {#each col as row (row.label)}
          <div class="row">
            <dt><kbd>{row.label}</kbd></dt>
            <dd>{row.text}</dd>
          </div>
        {/each}
      </dl>
    {/each}
  </div>
  <div class="foot">
    <label>
      <input type="checkbox" checked={singleKeys} onchange={(e) => onsinglekeys(e.currentTarget.checked)} />
      Single-letter keys
    </label>
    <span class="hint"><kbd>esc</kbd> closes</span>
  </div>
</div>

<style>
  .backdrop {
    position: fixed;
    inset: 0;
    background: rgba(0, 0, 0, 0.4);
    z-index: 20;
  }
  .panel {
    position: fixed;
    z-index: 21;
    top: 10vh;
    left: 50%;
    transform: translateX(-50%);
    width: min(76rem, 94vw);
    max-height: 80vh;
    overflow-y: auto;
    box-sizing: border-box;
    display: flex;
    flex-direction: column;
    gap: 0.7rem;
    padding: 1rem;
    background: var(--card);
    border: 1px solid var(--border);
    border-radius: 8px;
  }
  h2 {
    margin: 0;
    font-size: 1.05rem;
  }
  .cols {
    display: grid;
    grid-template-columns: repeat(3, 1fr);
    gap: 1.2rem;
  }
  @media (max-width: 52rem) {
    .cols {
      grid-template-columns: 1fr;
    }
  }
  dl {
    display: grid;
    grid-template-columns: auto 1fr;
    column-gap: 0.6rem;
    row-gap: 0.35rem;
    margin: 0;
    align-content: start;
  }
  .row {
    display: contents;
  }
  dt {
    white-space: nowrap;
  }
  dd {
    margin: 0;
    font-size: 0.8rem;
  }
  kbd {
    font-family: ui-monospace, monospace;
    font-size: 0.74rem;
    border: 1px solid var(--border);
    border-radius: 4px;
    padding: 0 0.35rem;
    background: var(--bg);
    color: var(--text);
  }
  .foot {
    display: flex;
    align-items: center;
    justify-content: space-between;
    border-top: 1px solid var(--border);
    padding-top: 0.6rem;
  }
  label {
    display: flex;
    align-items: center;
    gap: 0.5rem;
    font-size: 0.85rem;
  }
  input[type='checkbox'] {
    width: 1rem;
    height: 1rem;
    accent-color: var(--accent);
  }
  .hint {
    font-size: 0.78rem;
    color: var(--muted);
  }
</style>
