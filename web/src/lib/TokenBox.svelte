<script lang="ts">
  import { listProjects, storeGithubToken } from './api'
  import { CHECKING, copyText, errorText, ownerRepo, projectWhy, safeLink, steps, summary, title, tokenToSend, why } from './token-box'
  import type { ProjectEntry } from './types'

  let { project, reason = null, forProject = false, ondone = () => {} }: {
    project: string
    /** Opened from the project row: the why line is the token's age. */
    forProject?: boolean
    reason?: string | null
    /** A token was stored: reload the tickets. */
    ondone?: () => void
  } = $props()

  let entry = $state<ProjectEntry | null>(null)
  let field = $state('')
  let busy = $state(false)
  let result = $state<string | null>(null)
  let failed = $state(false)
  let linkEl = $state<HTMLElement | null>(null)
  let copied = $state<string | null>(null)

  $effect(() => {
    const name = project
    entry = null
    listProjects()
      .then((ps) => {
        if (name === project) entry = ps.find((p) => p.name === name) ?? null
      })
      .catch(() => {})
  })

  const repo = $derived(ownerRepo(entry?.repo_url) ?? project)
  const link = $derived(safeLink(entry?.github_token?.link))

  async function copyLink() {
    if (!link) return
    const ok = await copyText(link, navigator.clipboard, () => {
      if (!linkEl) return
      const r = document.createRange()
      r.selectNodeContents(linkEl)
      const sel = window.getSelection()
      sel?.removeAllRanges()
      sel?.addRange(r)
    })
    copied = ok ? 'link copied' : 'select the link and copy it'
  }

  async function save() {
    if (busy) return
    const token = tokenToSend(field)
    field = ''
    if (token === null) return
    busy = true
    failed = false
    result = CHECKING
    try {
      result = summary(await storeGithubToken(project, token))
      ondone()
    } catch (e) {
      failed = true
      result = errorText(e, token)
    } finally {
      busy = false
    }
  }
</script>

<section class="token" aria-label="GitHub token">
  <h3>{title(repo)}</h3>
  <p>{forProject ? projectWhy(entry?.github_token) : why(entry?.github_token, reason)}</p>
  <ol>
    {#each steps(repo) as s (s)}<li>{s}</li>{/each}
  </ol>
  {#if link}
    <div class="links">
      <a class="btn" href={link} target="_blank" rel="noopener noreferrer">Open GitHub's token page</a>
      <button type="button" class="btn" onclick={copyLink}>Copy link</button>
    </div>
    <code class="faint link" bind:this={linkEl}>{link}</code>
    {#if copied}<p role="status">{copied}</p>{/if}
  {/if}
  <!-- No <form>: a submitted password field invites a password manager to save the token. -->
  <div class="row">
    <input
      type="password"
      autocomplete="one-time-code"
      data-1p-ignore
      data-lpignore="true"
      data-bwignore
      data-form-type="other"
      onkeydown={(e) => { if (e.key === 'Enter') { e.preventDefault(); save() } }}
      spellcheck="false"
      aria-label="GitHub token"
      class="fld"
      bind:value={field}
    />
    <button type="button" class="btn go" disabled={busy || tokenToSend(field) === null} title={tokenToSend(field) === null ? 'paste the token first' : undefined} onclick={save}>save</button>
  </div>
  {#if result}<p role={failed ? 'alert' : 'status'} class:err={failed}>{result}</p>{/if}
</section>

<style>
  .token {
    display: flex;
    flex-direction: column;
    gap: 10px;
  }
  h3 {
    margin: 0;
    font: inherit;
    font-weight: 700;
    color: var(--bright);
  }
  p {
    margin: 0;
    overflow-wrap: anywhere;
  }
  ol {
    margin: 0;
    padding-left: 20px;
  }
  .links {
    display: flex;
    gap: 8px;
    align-self: flex-start;
  }
  .link {
    overflow-wrap: anywhere;
    user-select: all;
  }
  .row {
    display: flex;
    gap: 8px;
  }
</style>
