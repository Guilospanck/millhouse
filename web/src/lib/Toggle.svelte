<script lang="ts">
  let {
    checked = $bindable(),
    label,
    onchange,
  }: { checked: boolean; label: string; onchange?: (on: boolean) => void } = $props()

  function flip() {
    checked = !checked
    onchange?.(checked)
  }
</script>

<button type="button" role="switch" aria-checked={checked} onclick={flip}>
  <span class="box" class:on={checked}>{checked ? '[x]' : '[ ]'}</span>
  {label}
</button>

<style>
  button {
    font-family: var(--mono);
    color: var(--text);
    padding: 0;
  }
  .box.on {
    color: var(--done);
  }
</style>
