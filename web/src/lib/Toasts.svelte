<script lang="ts">
  import type { Toast, ToastKind } from './toasts'

  let {
    toasts,
    onpick,
    ondismiss,
  }: { toasts: Toast[]; onpick: (t: Toast) => void; ondismiss: (i: number) => void } = $props()

  const LABEL: Record<ToastKind, string> = {
    needs_you: 'Needs you',
    blocked: 'Blocked',
    in_review: 'In review',
    done: 'Done',
    token_expiring: 'Token expiring',
    removed: 'Removed',
  }
</script>

{#if toasts.length > 0}
  <div class="stack" aria-live="polite">
    {#each toasts as t, i (t)}
      <div class="toast {t.kind}" role="status">
        <div class="top">
          <span class="label">{LABEL[t.kind]}</span>
          <button type="button" class="dismiss" aria-label="Dismiss" onclick={() => ondismiss(i)}>
            <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true"><path d="M6 6l12 12M18 6L6 18"></path></svg>
          </button>
        </div>
        <span class="text">{t.text}</span>
        <button type="button" class="open" onclick={() => onpick(t)}>Open</button>
      </div>
    {/each}
  </div>
{/if}

<style>
  .stack {
    position: fixed;
    top: 6.4rem;
    right: 1rem;
    width: 320px;
    max-width: calc(100vw - 2rem);
    display: flex;
    flex-direction: column;
    gap: 0.5rem;
    z-index: 30;
  }
  .toast {
    --tone: var(--accent);
    background: var(--card);
    border: 1px solid var(--tone);
    border-radius: 8px;
    padding: 0.5rem 0.7rem;
    box-shadow: 0 6px 18px #00000033;
    display: flex;
    flex-direction: column;
    gap: 0.3rem;
  }
  .toast.needs_you {
    --tone: var(--you);
  }
  .toast.blocked {
    --tone: #d92d20;
  }
  .toast.done {
    --tone: var(--add);
  }
  .toast.token_expiring {
    --tone: #b54708;
  }
  .toast.removed {
    --tone: var(--muted);
  }
  .top {
    display: flex;
    align-items: center;
    justify-content: space-between;
  }
  .label {
    font-size: 0.7rem;
    text-transform: uppercase;
    letter-spacing: 0.04em;
    color: var(--tone);
  }
  .dismiss {
    all: unset;
    cursor: pointer;
    color: var(--muted);
    line-height: 0;
  }
  .text {
    font-size: 0.85rem;
    overflow-wrap: anywhere;
  }
  .open {
    align-self: flex-start;
    font: inherit;
    font-size: 0.78rem;
    padding: 0.1rem 0.6rem;
    border: 1px solid var(--border);
    background: var(--card);
    color: var(--text);
    border-radius: 6px;
    cursor: pointer;
  }
  .open:hover {
    border-color: var(--accent);
  }
</style>
