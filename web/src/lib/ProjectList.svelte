<script lang="ts">
  import { countsLine } from './projects'
  import type { ProjectEntry } from './types'

  let {
    projects,
    selected = null,
    onselect,
    onpart = () => {},
  }: {
    projects: ProjectEntry[]
    selected?: string | null
    onselect: (name: string | null) => void
    /** A click anywhere on the list. */
    onpart?: () => void
  } = $props()
</script>

<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_noninteractive_element_interactions -->
<nav class="projects" aria-label="Projects" onclick={onpart}>
  <button type="button" class:on={selected === null} aria-pressed={selected === null} onclick={() => onselect(null)}>
    All
  </button>
  {#each projects as p (p.name)}
    {@const line = countsLine(p.counts)}
    <button
      type="button"
      class:on={selected === p.name}
      aria-pressed={selected === p.name}
      title={p.problem ?? p.description ?? undefined}
      onclick={() => onselect(selected === p.name ? null : p.name)}
    >
      {p.name}
      {#if p.problem}<span class="problem">(broken file)</span>{/if}
      {#if line}<span class="muted">{line}</span>{/if}
    </button>
  {/each}
</nav>

<style>
  .projects {
    display: flex;
    flex-wrap: wrap;
    gap: 0.4rem;
    margin: 0 0 1rem;
  }
  button {
    font: inherit;
    font-size: 0.82rem;
    padding: 0.25rem 0.7rem;
    border-radius: 6px;
    border: 1px solid var(--border);
    background: var(--card);
    color: var(--text);
    cursor: pointer;
  }
  button.on {
    border-color: var(--accent);
    background: var(--accent);
    color: #fff;
  }
  .muted {
    margin-left: 0.3rem;
    opacity: 0.7;
  }
  .problem {
    margin-left: 0.3rem;
    color: #b42318;
  }
  button.on .problem {
    color: inherit;
  }
</style>
