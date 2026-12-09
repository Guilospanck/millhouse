<script module lang="ts">
  export type ProjectAction = 'remove' | 'refresh' | 'playbook' | 'token'
</script>

<script lang="ts">
  import { tick } from 'svelte'
  import { countsLine } from './projects'
  import { projectWhy, tokenForProject } from './token-box'
  import type { ProjectEntry } from './types'

  let {
    projects,
    selected = null,
    onselect,
    onpart = () => {},
    onaction = () => {},
    vertical = false,
  }: {
    projects: ProjectEntry[]
    selected?: string | null
    onselect: (name: string | null) => void
    /** A click anywhere on the list. */
    onpart?: () => void
    /** An item of a project's actions menu. */
    onaction?: (name: string, action: ProjectAction) => void
    /** The left-rail look: one project per row; below 700px it is the wrapping row again. */
    vertical?: boolean
  } = $props()

  let menuFor = $state<string | null>(null)
  let nav = $state<HTMLElement>()

  async function openMenu(name: string) {
    menuFor = menuFor === name ? null : name
    if (menuFor === null) return
    await tick()
    nav?.querySelector<HTMLElement>('[role="menuitem"]')?.focus()
  }

  function closeMenu(refocus: boolean) {
    const name = menuFor
    menuFor = null
    if (refocus && name) nav?.querySelector<HTMLElement>(`[data-more="${CSS.escape(name)}"]`)?.focus()
  }

  function choose(name: string, a: ProjectAction) {
    menuFor = null
    onaction(name, a)
  }

  function menukeys(e: KeyboardEvent) {
    if (e.key === 'Tab') return closeMenu(false)
    if (e.ctrlKey || e.metaKey || e.altKey) return
    // The menu owns its keys: the board's single-letter keys wait while it is open.
    e.stopPropagation()
    if (e.key === 'Escape') {
      e.preventDefault()
      return closeMenu(true)
    }
    if (e.key !== 'ArrowDown' && e.key !== 'ArrowUp') return
    e.preventDefault()
    const items = [...(e.currentTarget as HTMLElement).querySelectorAll<HTMLElement>('[role="menuitem"]')]
    const i = items.indexOf(document.activeElement as HTMLElement)
    items[(i + (e.key === 'ArrowDown' ? 1 : -1) + items.length) % items.length]?.focus()
  }
</script>

<svelte:window onclick={(e) => menuFor !== null && !(e.target as Element | null)?.closest?.('.row') && closeMenu(false)} />

<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_noninteractive_element_interactions -->
<nav bind:this={nav} class="projects" class:vertical aria-label="Projects" onclick={onpart}>
  <button type="button" class="all" class:on={selected === null} aria-pressed={selected === null} onclick={() => onselect(null)}>
    All
  </button>
  {#each projects as p (p.name)}
    {@const line = countsLine(p.counts)}
    <div class="row">
      <button
        type="button"
        class="pick"
        class:on={selected === p.name}
        aria-pressed={selected === p.name}
        title={p.problem ?? p.description ?? undefined}
        onclick={() => onselect(selected === p.name ? null : p.name)}
      >
        {p.name}
        {#if p.problem}<span class="problem">(broken file)</span>{/if}
        {#if line}<span class="muted">{line}</span>{/if}
      </button>
      <button
        type="button"
        class="more"
        data-more={p.name}
        aria-label={`${p.name} actions`}
        aria-haspopup="menu"
        aria-expanded={menuFor === p.name}
        onclick={() => openMenu(p.name)}
      >
        <svg width="14" height="14" viewBox="0 0 24 24" fill="currentColor" aria-hidden="true"><circle cx="5" cy="12" r="1.8"></circle><circle cx="12" cy="12" r="1.8"></circle><circle cx="19" cy="12" r="1.8"></circle></svg>
      </button>
      {#if menuFor === p.name}
        <!-- svelte-ignore a11y_interactive_supports_focus -->
        <div class="menu" role="menu" aria-label={`${p.name} actions`} onkeydown={menukeys}>
          <button type="button" role="menuitem" onclick={() => choose(p.name, 'playbook')}>
            <span class="icon"><svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8z"></path><path d="M14 3v5h5"></path></svg></span>
            <span class="label">Edit playbook</span><kbd>e</kbd>
          </button>
          <button type="button" role="menuitem" onclick={() => choose(p.name, 'refresh')}>
            <span class="icon"><svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M20 11a8 8 0 0 0-14.9-3M4 4v4h4"></path><path d="M4 13a8 8 0 0 0 14.9 3M20 20v-4h-4"></path></svg></span>
            <span class="label">Refresh the Claude setup</span><kbd>R</kbd>
          </button>
          {#if tokenForProject(p)}
            <button type="button" role="menuitem" onclick={() => choose(p.name, 'token')}>
              <span class="icon"><svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><circle cx="8" cy="15" r="4"></circle><path d="M11 12l9-9M17 6l3 3"></path></svg></span>
              <span class="label">GitHub token<span class="age">{projectWhy(p.github_token)}</span></span><kbd>t</kbd>
            </button>
          {/if}
          <div class="sep"></div>
          <button type="button" role="menuitem" class="danger" onclick={() => choose(p.name, 'remove')}>
            <span class="icon"><svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M4 7h16M10 11v6M14 11v6M6 7l1 13h10l1-13M9 7V4h6v3"></path></svg></span>
            <span class="label">Remove project</span><kbd>D</kbd>
          </button>
        </div>
      {/if}
    </div>
  {/each}
</nav>

<style>
  .projects {
    display: flex;
    flex-wrap: wrap;
    gap: 0.4rem;
    margin: 0 0 1rem;
  }
  .row {
    position: relative;
    display: flex;
    gap: 0.2rem;
  }
  .pick,
  .all,
  .more {
    font: inherit;
    font-size: 0.82rem;
    padding: 0.25rem 0.7rem;
    border-radius: 6px;
    border: 1px solid var(--border);
    background: var(--card);
    color: var(--text);
    cursor: pointer;
  }
  .more {
    padding: 0.25rem 0.4rem;
    display: inline-flex;
    align-items: center;
    color: var(--muted);
  }
  .pick.on,
  .all.on {
    border-color: var(--accent);
    background: var(--accent);
    color: #fff;
  }
  .muted {
    margin-left: 0.3rem;
    opacity: 0.7;
  }
  .menu {
    position: absolute;
    top: 100%;
    left: 0;
    z-index: 25;
    width: min(21rem, 90vw);
    margin-top: 0.2rem;
    padding: 0.3rem;
    display: flex;
    flex-direction: column;
    background: var(--card);
    border: 1px solid var(--border);
    border-radius: 8px;
    box-shadow: 0 6px 18px #0004;
  }
  .menu button {
    all: unset;
    cursor: pointer;
    display: flex;
    gap: 0.55rem;
    align-items: flex-start;
    padding: 0.4rem 0.5rem;
    border-radius: 6px;
    font-size: 0.85rem;
    color: var(--text);
  }
  .menu button:hover,
  .menu button:focus-visible {
    background: var(--bg);
  }
  .menu button:focus-visible {
    outline: 2px solid var(--accent);
  }
  .menu .danger,
  .menu .danger .icon {
    color: var(--del);
  }
  .icon {
    margin-top: 0.1rem;
    color: var(--muted);
  }
  .label {
    flex: 1;
  }
  .age {
    display: block;
    color: var(--muted);
    font-size: 0.74rem;
    margin-top: 0.1rem;
  }
  .sep {
    height: 1px;
    background: var(--border);
    margin: 0.25rem 0;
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
  @media (min-width: 700px) {
    .vertical {
      flex-direction: column;
      flex-wrap: nowrap;
      margin: 0;
    }
    .vertical .all {
      width: 100%;
      text-align: left;
    }
    .vertical .pick {
      display: flex;
      flex-direction: column;
      align-items: flex-start;
      flex: 1;
      min-width: 0;
      text-align: left;
      gap: 0.1rem;
    }
    .vertical .muted {
      margin-left: 0;
      font-size: 0.75rem;
    }
    .vertical .menu {
      top: 0;
      left: calc(100% + 0.4rem);
      margin-top: 0;
      width: 21rem;
    }
  }
  .problem {
    margin-left: 0.3rem;
    color: #b42318;
  }
  .pick.on .problem {
    color: inherit;
  }
</style>
