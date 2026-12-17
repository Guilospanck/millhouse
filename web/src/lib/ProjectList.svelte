<script module lang="ts">
  export type ProjectAction = 'remove' | 'refresh' | 'playbook' | 'token' | 'toolchains'
</script>

<script lang="ts">
  import { tick } from 'svelte'
  import { NEEDS_IMAGE_HINT } from './image-box'
  import { dotTone, type Group, type ProjectRow } from './left'
  import { contextColor, tileColor, tileLetter } from './theme'
  import { projectWhy, tokenForProject } from './token-box'
  import type { ProjectEntry } from './types'

  let {
    groups,
    projects,
    board,
    selectedComputer,
    selected = null,
    ticket = null,
    onselect,
    oncomputer = () => {},
    onagent = () => {},
    onaction = () => {},
    compact = false,
  }: {
    /** One group per computer, each with its header row (lib/left.ts). */
    groups: Group[]
    /** The board's computer's project entries, for the actions menu. */
    projects: ProjectEntry[]
    /** The computer whose board is shown: only its projects have the actions menu. */
    board: string
    /** The computer and project selected, and the ticket selected on an agent row (the board's cursor). */
    selectedComputer: string
    selected?: string | null
    ticket?: string | null
    onselect: (computer: string, name: string) => void
    /** A click on a computer's header row. */
    oncomputer?: (computer: string) => void
    /** A click on an agent row: its computer and ticket. */
    onagent?: (computer: string, ticket: string) => void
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
  {#each groups as g (g.name)}
    {@const here = selectedComputer === g.name}
    {#if compact}
      <button
        type="button"
        class="ctile chead"
        title={`${g.name}  ${g.note}`}
        aria-label={`${g.name}, ${g.note}`}
        onclick={() => oncomputer(g.name)}
      >
        <span class="dot {dotTone(g.state)}">●</span>
      </button>
      {#each g.rows as r (r.name)}
        {@const on = here && selected === r.name}
        <button
          type="button"
          class="ctile"
          data-row={`${g.name}|${r.name}`}
          class:on
          aria-pressed={on}
          aria-label={markText(r) ? `${r.name}, ${markText(r)}` : r.name}
          title={r.name}
          onclick={() => onselect(g.name, r.name)}
        >
          <span class="tile" style:background={tileColor(r.name)}>{tileLetter(r.name)}</span>
          {#each r.marks as m (m.glyph)}
            <span class="mark {m.tone}">{m.glyph}{m.n}</span>
          {/each}
        </button>
      {/each}
    {:else}
      <button type="button" class="head" class:holds={g.holds} aria-current={g.holds ? 'true' : undefined} data-computer={g.name} title={g.note} onclick={() => oncomputer(g.name)}>
        <span class="hmark" aria-hidden="true">{g.holds ? '▸' : ''}</span>
        <span class="dot {dotTone(g.state)}">●</span>
        <span class="hname" title={g.name}>{g.name}</span>
        <span class="note" class:off={!g.on}>{g.note}</span>
      </button>
      {#if g.on && g.rows.length === 0 && (g.state === 'local' || g.state === 'connected')}<div class="faint sub">no projects</div>{/if}
      {#each g.rows as r (r.name)}
        {@const on = here && selected === r.name}
        {@const mine = g.name === board}
        <div class="row" class:on>
          <button
            type="button"
            class="pick"
            data-row={`${g.name}|${r.name}`}
            class:on
            aria-pressed={on}
            title={r.problem ?? (mine ? entry(r.name)?.description : undefined) ?? undefined}
            onclick={() => onselect(g.name, r.name)}
          >
            <span class="tile" style:background={tileColor(r.name)}>{tileLetter(r.name)}</span>
            <span class="name" title={r.name}>{r.name}</span>
            {#if r.context}<span class="ctx" style:color={contextColor(r.context)}>{r.context}</span>{/if}
            {#if r.removing}<span class="faint">removing</span>{/if}
            {#each r.marks as m (m.glyph)}
              <span class="mark {m.tone}">{m.glyph}{m.n}</span>
            {/each}
            {#if r.token}<span class="mark needs">🔑 token</span>{/if}
            {#if r.problem}<span class="faint">(broken file)</span>{/if}
          </button>
          {#if mine}
          <button
            type="button"
            class="more"
            data-more={r.name}
            aria-label={`actions for ${r.name}`}
            aria-haspopup="menu"
            aria-expanded={menuFor === r.name}
            onclick={() => openMenu(r.name)}
          >⋯</button>
          {/if}
          {#if mine && menuFor === r.name}
{@const p = entry(r.name)}
          <!-- svelte-ignore a11y_interactive_supports_focus -->
          <div class="menu" role="menu" aria-label={`${r.name} actions`} onkeydown={menukeys}>
            <button type="button" role="menuitem" onclick={() => choose(r.name, 'playbook')}>
              <span class="icon"><svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8z"></path><path d="M14 3v5h5"></path></svg></span>
              <span class="label">Edit playbook</span><kbd>e</kbd>
            </button>
            <button type="button" role="menuitem" onclick={() => choose(r.name, 'toolchains')}>
              <span class="icon"><svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M14.7 6.3a4 4 0 0 0-5 5L3 18l3 3 6.7-6.7a4 4 0 0 0 5-5l-2.4 2.4-2.6-.6-.6-2.6z"></path></svg></span>
              <span class="label">Toolchains</span><kbd>T</kbd>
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
        {#if r.hint}<div class="sub faint">{r.hint}</div>{:else if r.tokenNeeded}<div class="sub faint">GitHub token needed</div>{/if}
        {#if r.image}<div class="sub" title={r.image.text} class:warn={r.image.warn} class:faint={!r.image.warn}>{r.image.text}</div>
          {#if r.imageHint}<div class="sub hint">{#each NEEDS_IMAGE_HINT as p, i (i)}{#if p.key}<b>{p.text}</b>{:else}{p.text}{/if}{/each}</div>{/if}{/if}
        {#if r.warn}<div class="sub warn">{r.warn}</div>{/if}
        {#each r.agents as a (a.ticket)}
          {@const sel = here && ticket === a.ticket}
          <button type="button" class="agent" class:on={sel} data-row={`${g.name}|@${a.ticket}`} aria-pressed={sel} onclick={() => onagent(g.name, a.ticket)}>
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
  {/each}
</nav>

<style>
  .projects {
    display: flex;
    flex-direction: column;
    padding: 4px 4px 4px;
  }
  .head {
    all: unset;
    cursor: pointer;
    box-sizing: border-box;
    width: 100%;
    display: flex;
    gap: 6px;
    padding: 1px 4px;
    white-space: nowrap;
  }
  .hmark {
    width: 1ch;
    color: var(--bright);
    font-weight: 700;
  }
  .hname {
    color: var(--text);
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .holds .hname {
    color: var(--bright);
    font-weight: 700;
  }
  .ctx {
    flex: 0 100 auto;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .note {
    color: var(--faint);
  }
  .note.off,
  .dot.off {
    color: var(--fail);
  }
  .dot.connecting {
    color: var(--work);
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
  /* its own row under the warning, indented under the warning's text, normal colour, wraps (a key is never cut) */
  .sub.hint {
    padding-left: calc(32px + 2ch);
    white-space: normal;
    overflow: visible;
    color: var(--text);
  }
  .sub.hint b {
    color: var(--bright);
    white-space: nowrap;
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
