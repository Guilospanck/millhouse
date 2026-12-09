<script lang="ts">
  import { listProjects, storeGithubToken } from './api'
  import { CHECKING, errorText, ownerRepo, projectWhy, safeLink, steps, summary, title, tokenToSend, why } from './token-box'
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
    <a class="button" href={link} target="_blank" rel="noopener noreferrer">Open GitHub's token page</a>
  {/if}
  <form onsubmit={(e) => { e.preventDefault(); save() }}>
    <input
      type="password"
      autocomplete="off"
      spellcheck="false"
      aria-label="GitHub token"
      bind:value={field}
    />
    <button type="submit" class="primary" disabled={busy}>Save</button>
  </form>
  {#if result}<p role={failed ? 'alert' : 'status'} class:error={failed}>{result}</p>{/if}
</section>
