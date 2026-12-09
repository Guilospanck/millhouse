<script lang="ts">
  import Pane from './Pane.svelte'
  import Toggle from './Toggle.svelte'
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

<div class="scrim" role="presentation" onclick={onclose}></div>
<div class="dlg wide">
  <Pane title="keys" class="dlgp">
    {#snippet right()}esc{/snippet}
    <div class="dlg-body" role="dialog" aria-modal="true" aria-label="Keys" tabindex="-1" use:dialogFocus>
      <div class="cols">
        {#each columns as col}
          <dl>
            {#each col as row (row.label)}
              <div class="kr">
                <dt><kbd>{row.label}</kbd></dt>
                <dd>{row.text}</dd>
              </div>
            {/each}
          </dl>
        {/each}
      </div>
      <div class="dfoot">
        <Toggle checked={singleKeys} label="single-letter keys" onchange={onsinglekeys} />
        <span><kbd>esc</kbd> closes</span>
      </div>
    </div>
  </Pane>
</div>

<style>
  .cols {
    display: grid;
    grid-template-columns: repeat(3, 1fr);
    gap: 20px;
  }
  @media (max-width: 52rem) {
    .cols {
      grid-template-columns: 1fr;
    }
  }
  dl {
    display: grid;
    grid-template-columns: auto 1fr;
    column-gap: 12px;
    row-gap: 4px;
    margin: 0;
    align-content: start;
  }
  .kr {
    display: contents;
  }
  dt {
    white-space: nowrap;
  }
  dd {
    margin: 0;
    color: var(--faint);
  }
</style>
