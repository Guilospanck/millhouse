<script lang="ts">
  import { onMount } from 'svelte'
  import { getRunnerStatus, listProjects, listTickets } from './lib/api'
  import { subscribe } from './lib/events'
  import { followMove } from './lib/ids'
  import Board from './lib/Board.svelte'
  import { confirmDiscard } from './lib/board'
  import { latestWins } from './lib/latest'
  import NewProject from './lib/NewProject.svelte'
  import NewTicket from './lib/NewTicket.svelte'
  import ProjectList from './lib/ProjectList.svelte'
  import TicketDrawer from './lib/TicketDrawer.svelte'
  import type { EventsStatus } from './lib/events'
  import type { ProjectEntry, RunnerStatus, TicketEntry } from './lib/types'

  let entries = $state<TicketEntry[]>([])
  let runner = $state<RunnerStatus | null>(null)
  let error = $state<string | null>(null)
  let stream = $state<EventsStatus>('connected')
  let selectedId = $state<string | null>(null)
  let projects = $state<ProjectEntry[]>([])
  let projectFilter = $state<string | null>(null)
  let creating = $state(false)
  let creatingProject = $state(false)
  let drawerDirty = $state(false)

  function select(id: string) {
    if (id !== selectedId && !confirmDiscard(drawerDirty)) return
    selectedId = id
  }

  const selected = $derived(
    entries.find((e) => e.kind === 'ok' && e.ticket.id === selectedId) ?? null,
  )

  // Loads may overlap (stream events, drawer actions); only the newest response counts.
  const fetchList = latestWins(
    listTickets,
    (list) => {
      entries = list
      error = null
    },
    (e) => (error = e instanceof Error ? e.message : String(e)),
  )
  // The runner banner is secondary: a failed fetch keeps the last known status.
  const fetchRunner = latestWins(
    getRunnerStatus,
    (s) => (runner = s),
    () => {},
  )
  // The project list is secondary too: a failed fetch keeps the last known list.
  const fetchProjects = latestWins(
    listProjects,
    (list) => (projects = list),
    () => {},
  )
  // While any ticket is working or a drawer is open, poll the runner status so the step line and chat stay fresh.
  const anyWorking = $derived(entries.some((e) => e.kind === 'ok' && e.ticket.status === 'working'))
  // An open drawer needs the runner's chat (queued messages, kept session) and its entry too.
  const drawerOpen = $derived(selected?.kind === 'ok')
  $effect(() => {
    if (!anyWorking && !drawerOpen) return
    const timer = setInterval(() => void fetchRunner(), 5000)
    return () => clearInterval(timer)
  })
  let loaded = false
  // Resolves once the ticket list is in, so a drawer that moved its ticket can select the
  // new name only when the list has it.
  function load(): Promise<void> {
    loaded = true
    void fetchRunner()
    void fetchProjects()
    return fetchList()
  }

  onMount(() =>
    // Every (re)connection triggers a load, the first one included. When the stream
    // never connects (no or bad token, server trouble), load once anyway so the board
    // and its error message still show.
    subscribe((m) => {
      if (m) selectedId = followMove(selectedId, m)
      load()
    }, {
      onStatus: (s) => {
        stream = s
        if (s !== 'connected' && !loaded) load()
      },
    }),
  )
</script>

<main>
  <header>
    <h1>millhouse</h1>
    <button type="button" class="new" onclick={() => (creating = true)}>New ticket</button>
    <button type="button" class="new" onclick={() => (creatingProject = true)}>New project</button>
    {#if stream === 'unauthorized'}
      <p class="error" role="status">
        Access token missing or rejected. Open the URL printed by <code>millhouse serve</code>.
      </p>
    {:else if stream === 'reconnecting'}
      <p class="error" role="status">Connection lost, retrying...</p>
    {:else if error}
      <p class="error" role="status">
        {error} If this persists, open the URL printed by <code>millhouse serve</code>.
      </p>
    {/if}
  </header>
  <ProjectList {projects} selected={projectFilter} onselect={(n) => (projectFilter = n)} />
  <Board {entries} {projects} project={projectFilter} {runner} {selectedId} onselect={select} />
</main>

{#if selected?.kind === 'ok'}
  <TicketDrawer
    ticket={selected.ticket}
    projects={projects.map((p) => p.name)}
    problems={selected.problems}
    onclose={() => (selectedId = null)}
    onchange={load}
    onmoved={(id) => (selectedId = id)}
    chat={runner?.chat?.[selected.ticket.id] ?? null}
    active={!!runner?.tickets?.some((t) => t.id === selected.ticket.id)}
    spent={runner?.tickets?.find((t) => t.id === selected.ticket.id)?.spent_usd ?? null}
    onsent={() => void fetchRunner()}
    bind:dirty={drawerDirty}
    escapeEnabled={!creating && !creatingProject}
  />
{/if}

{#if creating}
  <NewTicket
    projects={projects.map((p) => p.name)}
    oncancel={() => (creating = false)}
    oncreated={(t) => {
      creating = false
      select(t.id)
      load()
    }}
  />
{/if}

{#if creatingProject}
  <NewProject
    oncancel={() => (creatingProject = false)}
    oncreated={(id) => {
      creatingProject = false
      if (id) select(id)
      load()
    }}
  />
{/if}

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
  .new {
    margin: 0 0 1rem;
    font: inherit;
    padding: 0.3rem 0.8rem;
    border-radius: 6px;
    border: 1px solid var(--accent);
    background: var(--accent);
    color: #fff;
    cursor: pointer;
  }
  .error {
    margin: 0 0 1rem;
    font-size: 0.85rem;
    color: #b42318;
  }
</style>
