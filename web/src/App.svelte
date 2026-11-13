<script lang="ts">
  import { onMount } from 'svelte'
  import { listTickets } from './lib/api'
  import { subscribe } from './lib/events'
  import Board from './lib/Board.svelte'
  import type { TicketEntry } from './lib/types'

  let entries = $state<TicketEntry[]>([])
  let error = $state<string | null>(null)
  // Task 9 opens a detail panel for this ticket.
  let selectedId = $state<string | null>(null)

  async function load() {
    try {
      entries = await listTickets()
      error = null
    } catch (e) {
      error = e instanceof Error ? e.message : String(e)
    }
  }

  onMount(() => {
    void load()
    return subscribe(() => void load())
  })
</script>

<main>
  <header>
    <h1>millhouse</h1>
    {#if error}
      <p class="error" role="status">
        {error} If this persists, open the URL printed by <code>millhouse serve</code>.
      </p>
    {/if}
  </header>
  <Board {entries} {selectedId} onselect={(id) => (selectedId = id)} />
</main>

<style>
  main {
    padding: 1rem;
  }
  header {
    display: flex;
    flex-wrap: wrap;
    align-items: baseline;
    gap: 1rem;
  }
  h1 {
    margin: 0 0 1rem;
    font-size: 1.2rem;
  }
  .error {
    margin: 0 0 1rem;
    font-size: 0.85rem;
    color: #b42318;
  }
</style>
