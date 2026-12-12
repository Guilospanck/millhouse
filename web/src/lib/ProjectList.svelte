<script module lang="ts">
  export type ProjectAction = 'remove' | 'refresh' | 'playbook' | 'token'
</script>

<script lang="ts">
  import { tick } from 'svelte'
  import type { ComputerHead, ProjectRow } from './left'
  import { tileColor, tileLetter } from './theme'
  import { projectWhy, tokenForProject } from './token-box'
  import type { ProjectEntry } from './types'

  let {
    head,
    rows,
    projects,
    selected = null,
    ticket = null,
    onselect,
    onagent = () => {},
    onaction = () => {},
    compact = false,
  }: {
    /** The computer whose board is shown, the first row as in the terminal app. */
    head: ComputerHead
    /** The projects with their agents (lib/left.ts). */
    rows: ProjectRow[]
    /** The project entries, for the actions menu. */
    projects: ProjectEntry[]
    selected?: string | null
    /** The ticket selected on an agent row (the board's cursor). */
    ticket?: string | null
    onselect: (name: string) => void
    /** A click on an agent row: its ticket. */
    onagent?: (ticket: string) => void
    /** An item of a project's actions menu. */
    onaction?: (name: string, action: ProjectAction) => void
    /** The folded rail: one tile per project, marks under it. */
    compact?: boolean
  } = $props()

  let menuFor = $state<string | null>(null)
  let nav = $state<HTMLElement>()

  const entry = (name: string) => projects.find((p) => p.name === name)
  const markText = (r: ProjectRow) =>
    r.marks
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

<nav bind:this={nav} class="projects" class:compact aria-label="Projects">
  {#if compact}
    <div class="ctile chead" title={`${head.name}  ${head.note}`} aria-label={`${head.name}, ${head.note}`}>
      <span class="dot" class:off={!head.on}>●</span>
    </div>
    {#each rows as r (r.name)}
      <button
        type="button"
        class="ctile"
        data-row={r.name}
        class:on={selected === r.name}
        aria-pressed={selected === r.name}
        aria-label={markText(r) ? `${r.name}, ${markText(r)}` : r.name}
        title={r.name}
        onclick={() => onselect(r.name)}
      >
        <span class="tile" style:background={tileColor(r.name)}>{tileLetter(r.name)}</span>
        {#each r.marks as m (m.glyph)}
          <span class="mark {m.tone}">{m.glyph}{m.n}</span>
        {/each}
      </button>
    {/each}
  {:else}
    <div class="head" title={head.note === 'local' ? 'this computer' : head.note === 'off' ? 'not seen lately' : 'over ssh'}>
      <span class="dot" class:off={!head.on}>●</span>
      <span class="hname">{head.name}</span>
      <span class="note" class:off={!head.on}>{head.note}</span>
    </div>
    {#if rows.length === 0}<div class="faint sub">no projects</div>{/if}
    {#each rows as r (r.name)}
      <div class="row" class:on={selected === r.name}>
        <button
          type="button"
          class="pick"
          data-row={r.name}
          class:on={selected === r.name}
          aria-pressed={selected === r.name}
          title={r.problem ?? entry(r.name)?.description ?? undefined}
          onclick={() => onselect(r.name)}
        >
          <span class="tile" style:background={tileColor(r.name)}>{tileLetter(r.name)}</span>
          <span class="name">{r.name}</span>
          {#if r.removing}<span class="faint">removing</span>{/if}
          {#each r.marks as m (m.glyph)}
            <span class="mark {m.tone}">{m.glyph}{m.n}</span>
          {/each}
          {#if r.token}<span class="mark needs">🔑 token</span>{/if}
          {#if r.problem}<span class="faint">(broken file)</span>{/if}
        </button>
        <button
          type="button"
          class="more"
          data-more={r.name}
          aria-label={`actions for ${r.name}`}
          aria-haspopup="menu"
          aria-expanded={menuFor === r.name}
          onclick={() => openMenu(r.name)}
        >⋯</button>
        {#if menuFor === r.name}
          {@const p = entry(r.name)}
          <!-- svelte-ignore a11y_interactive_supports_focus -->
          <div class="menu" role="menu" aria-label={`${r.name} actions`} onkeydown={menukeys}>
            <button type="button" role="menuitem" onclick={() => choose(r.name, 'playbook')}>
              <span class="icon"><svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8z"></path><path d="M14 3v5h5"></path></svg></span>
              <span class="label">Edit playbook</span><kbd>e</kbd>
            </button>
            <button type="button" role="menuitem" onclick={() => choose(r.name, 'refresh')}>
              <span class="icon"><svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M20 11a8 8 0 0 0-14.9-3M4 4v4h4"></path><path d="M4 13a8 8 0 0 0 14.9 3M20 20v-4h-4"></path></svg></span>
              <span class="label">Refresh the Claude setup</span><kbd>R</kbd>
            </button>
            {#if tokenForProject(p)}
              <button type="button" role="menuitem" onclick={() => choose(r.name, 'token')}>
                <span class="icon"><svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><circle cx="8" cy="15" r="4"></circle><path d="M11 12l9-9M17 6l3 3"></path></svg></span>
                <span class="label">GitHub token<span class="age">{projectWhy(p?.github_token)}</span></span><kbd>t</kbd>
              </button>
            {/if}
            <div class="sep"></div>
            <button type="button" role="menuitem" class="danger" onclick={() => choose(r.name, 'remove')}>
              <span class="icon"><svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M4 7h16M10 11v6M14 11v6M6 7l1 13h10l1-13M9 7V4h6v3"></path></svg></span>
              <span class="label">Remove project</span><kbd>D</kbd>
            </button>
          </div>
        {/if}
      </div>
      {#if r.hint}<div class="sub faint">{r.hint}</div>{/if}
      {#if r.warn}<div class="sub warn">{r.warn}</div>{/if}
      {#each r.agents as a (a.ticket)}
        <button type="button" class="agent" class:on={ticket === a.ticket} data-row={`@${a.ticket}`} aria-pressed={ticket === a.ticket} onclick={() => onagent(a.ticket)}>
          {#if a.asking}
            <span class="mark needs">{'◉ '}</span>{a.ticket}<span class="mark needs">{'  agent asks'}</span>
          {:else}
            <!-- a running agent spins, as in the terminal app -->
            {#if a.runs}<span class="mark work"><span class="spin"></span>{' '}</span>{:else}<span class="faint">{'· '}</span>{/if}{a.ticket}<span class="faint">{'  main'}</span>
          {/if}
        </button>
      {/each}
    {/each}
  {/if}
</nav>

<style>
  .projects {
    display: flex;
    flex-direction: column;
    padding: 4px 4px 4px;
  }
  .head {
    display: flex;
    gap: 6px;
    padding: 1px 4px;
    white-space: nowrap;
  }
  .hname {
    color: var(--bright);
    font-weight: 700;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .note {
    color: var(--faint);
  }
  .note.off,
  .dot.off {
    color: var(--fail);
  }
  .sub {
    padding: 0 4px 0 32px;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .warn {
    color: var(--needs);
  }
  .agent {
    display: block;
    white-space: pre;
    text-align: left;
    padding: 1px 4px 1px 32px;
    color: var(--text);
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .agent.on {
    background: var(--sel);
  }
  .chead {
    padding-bottom: 6px;
    border-bottom: 1px solid var(--faint-line);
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
  .row.on {
    background: var(--sel);
  }
  .pick {
    display: flex;
    align-items: center;
    gap: 6px;
    text-align: left;
    padding: 1px 4px;
    color: var(--text);
    min-width: 0;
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
