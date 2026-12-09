<script module lang="ts">
  export type ProjectAction = 'remove' | 'refresh' | 'playbook' | 'token'
</script>

<script lang="ts">
  import { tick } from 'svelte'
  import { projectMarks } from './projects'
  import { tileColor, tileLetter } from './theme'
  import { projectWhy, tokenForProject } from './token-box'
  import type { ProjectEntry } from './types'

  let {
    projects,
    selected = null,
    onselect,
    onpart = () => {},
    onaction = () => {},
    onnew = () => {},
    compact = false,
  }: {
    projects: ProjectEntry[]
    selected?: string | null
    onselect: (name: string | null) => void
    /** A click anywhere on the list. */
    onpart?: () => void
    /** An item of a project's actions menu. */
    onaction?: (name: string, action: ProjectAction) => void
    /** The `N new project` row. */
    onnew?: () => void
    /** The folded rail: one tile per project, marks under it. */
    compact?: boolean
  } = $props()

  let menuFor = $state<string | null>(null)
  let nav = $state<HTMLElement>()

  const markText = (p: ProjectEntry) =>
    projectMarks(p.counts)
      .map((m) => `${m.n} ${m.tone === 'needs' ? 'needs you' : m.tone === 'work' ? 'working' : m.tone === 'fail' ? 'failed' : m.tone}`)
      .join(', ')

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
<nav bind:this={nav} class="projects" class:compact aria-label="Projects" onclick={onpart}>
  {#if compact}
    <button type="button" class="ctile" class:on={selected === null} aria-pressed={selected === null} aria-label="all projects" onclick={() => onselect(null)}>
      <span class="dot">{selected === null ? '●' : '○'}</span>
    </button>
    {#each projects as p (p.name)}
      <button
        type="button"
        class="ctile"
        class:on={selected === p.name}
        aria-pressed={selected === p.name}
        aria-label={markText(p) ? `${p.name}, ${markText(p)}` : p.name}
        title={p.name}
        onclick={() => onselect(selected === p.name ? null : p.name)}
      >
        <span class="tile" style:background={tileColor(p.name)}>{tileLetter(p.name)}</span>
        {#each projectMarks(p.counts) as m (m.glyph)}
          <span class="mark {m.tone}">{m.glyph}{m.n}</span>
        {/each}
      </button>
    {/each}
  {:else}
  <button type="button" class="all" class:on={selected === null} aria-pressed={selected === null} onclick={() => onselect(null)}>
    <span class="dot">{selected === null ? '●' : '○'}</span> <span class="name">all</span>
  </button>
  {#each projects as p (p.name)}
    <div class="row" class:on={selected === p.name}>
      <button
        type="button"
        class="pick"
        class:on={selected === p.name}
        aria-pressed={selected === p.name}
        title={p.problem ?? p.description ?? undefined}
        onclick={() => onselect(selected === p.name ? null : p.name)}
      >
        <span class="tile" style:background={tileColor(p.name)}>{tileLetter(p.name)}</span>
        <span class="name">{p.name}</span>
        {#each projectMarks(p.counts) as m (m.glyph)}
          <span class="mark {m.tone}">{m.glyph}{m.n}</span>
        {/each}
        {#if p.problem}<span class="faint">(broken file)</span>{/if}
      </button>
      <button
        type="button"
        class="more"
        data-more={p.name}
        aria-label={`actions for ${p.name}`}
        aria-haspopup="menu"
        aria-expanded={menuFor === p.name}
        onclick={() => openMenu(p.name)}
      >⋯</button>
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
  <button type="button" class="new" onclick={onnew}><kbd>N</kbd> new project</button>
  {/if}
</nav>

<style>
  .projects {
    display: flex;
    flex-direction: column;
    padding: 10px 4px 4px;
  }
  .projects.compact {
    padding: 6px 0;
    align-items: stretch;
    gap: 6px;
  }
  .ctile {
    display: flex;
    flex-direction: column;
    align-items: center;
    padding: 2px 0;
    font-size: 10px;
    color: var(--text);
  }
  .ctile.on {
    background: var(--sel);
  }
  .ctile .tile {
    display: inline-grid;
    place-items: center;
    width: 18px;
    height: 16px;
    border-radius: 3px;
    color: #161616;
    font-weight: 700;
    font-size: 11px;
  }
  .row {
    position: relative;
    display: flex;
    align-items: center;
  }
  .row.on,
  .all.on {
    background: var(--sel);
  }
  .all,
  .pick,
  .new {
    display: flex;
    align-items: center;
    gap: 6px;
    text-align: left;
    padding: 1px 4px;
    color: var(--text);
    min-width: 0;
  }
  .all {
    width: 100%;
  }
  .pick {
    flex: 1;
  }
  .dot {
    color: var(--done);
  }
  .name {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .on .name {
    color: var(--bright);
    font-weight: 700;
  }
  .mark.needs {
    color: var(--needs);
  }
  .mark.work {
    color: var(--work);
  }
  .mark.fail {
    color: var(--fail);
  }
  .faint {
    color: var(--faint);
  }
  .more {
    padding: 0 4px;
    color: var(--faint);
    opacity: 0;
  }
  .row:hover .more,
  .row:focus-within .more,
  .more[aria-expanded='true'] {
    opacity: 1;
  }
  .new {
    margin-top: 8px;
    color: var(--faint);
  }
  .menu {
    position: absolute;
    top: 100%;
    left: 4px;
    right: 4px;
    z-index: 25;
    padding: 4px;
    display: flex;
    flex-direction: column;
    background: var(--bg);
    border: 1px solid var(--faint-line);
    border-radius: 4px;
  }
  .menu button {
    all: unset;
    cursor: pointer;
    display: flex;
    gap: 6px;
    align-items: flex-start;
    padding: 2px 4px;
    color: var(--text);
  }
  .menu button:hover,
  .menu button:focus-visible {
    background: var(--sel);
    color: var(--bright);
  }
  .menu button:focus-visible {
    outline: 1px solid var(--focus);
  }
  .menu .danger,
  .menu .danger .icon {
    color: var(--fail);
  }
  .icon {
    margin-top: 2px;
    color: var(--faint);
  }
  .label {
    flex: 1;
  }
  .age {
    display: block;
    color: var(--faint);
  }
  .sep {
    height: 1px;
    background: var(--faint-line);
    margin: 4px 0;
  }
</style>
