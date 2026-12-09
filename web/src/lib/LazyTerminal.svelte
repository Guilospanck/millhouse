<script lang="ts">
  // Loads Terminal.svelte (and xterm with it) the first time a session pane shows, so the
  // board's own bundle stays small; the module is cached after the first load.
  import type { ComponentProps } from 'svelte'
  import type TerminalType from './Terminal.svelte'

  let props: ComponentProps<typeof TerminalType> = $props()

  const load = import('./Terminal.svelte')
</script>

{#await load}
  <p class="loading">loading the terminal…</p>
{:then mod}
  <mod.default {...props} />
{:catch e}
  <p class="loading">the terminal could not load: {e instanceof Error ? e.message : String(e)}</p>
{/await}

<style>
  .loading {
    margin: 0;
    padding: 0.5rem;
    color: var(--muted);
    font-size: 0.85rem;
  }
</style>
