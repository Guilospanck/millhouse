<script lang="ts">
  import { richLines } from './rich'

  let { text }: { text: string } = $props()
  const lines = $derived(richLines(text))
</script>

{#each lines as line, i (i)}<span class="rl">{#each line as p}{#if p.kind === 'code'}<code>{p.text}</code>{:else if p.kind === 'label'}<span class="faint">{p.text}</span>{:else}{p.text}{/if}{/each}</span>{/each}

<style>
  .rl {
    display: block;
    overflow-wrap: anywhere;
  }
  code {
    color: var(--bright);
    font-weight: 700;
  }
  .faint {
    color: var(--faint);
  }
</style>
