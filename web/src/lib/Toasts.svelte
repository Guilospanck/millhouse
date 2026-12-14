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
    claude_token: 'Claude token',
    removed: 'Removed',
  }
</script>

{#if toasts.length > 0}
  <div class="stack" aria-live="polite">
    {#each toasts as t, i (t)}
      <div class="toast {t.kind}" role="status">
        <div class="top">
          <span class="label">{LABEL[t.kind].toLowerCase()}</span>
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
    bottom: 40px;
    right: 16px;
    width: 340px;
    max-width: calc(100vw - 32px);
    display: flex;
    flex-direction: column;
    gap: 8px;
    z-index: 30;
  }
  .toast {
    --tone: var(--frame);
    background: var(--bg);
    border: 1px solid var(--tone);
    border-radius: 6px;
    padding: 6px 10px;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .toast.needs_you {
    --tone: var(--needs);
  }
  .toast.blocked {
    --tone: var(--fail);
  }
  .toast.in_review {
    --tone: var(--review);
  }
  .toast.done {
    --tone: var(--done);
  }
  .toast.token_expiring {
    --tone: var(--code);
  }
  .toast.claude_token {
    --tone: var(--needs);
  }
  .toast.removed {
    --tone: var(--frame);
  }
  .top {
    display: flex;
    align-items: center;
    justify-content: space-between;
  }
  .label {
    font-weight: 700;
    color: var(--tone);
  }
  .toast.removed .label {
    color: var(--faint);
  }
  .dismiss {
    all: unset;
    cursor: pointer;
    color: var(--faint);
    line-height: 0;
  }
  .dismiss:hover {
    color: var(--bright);
  }
  .text {
    color: var(--text);
    overflow-wrap: anywhere;
  }
  .open {
    align-self: flex-start;
    padding: 1px 10px;
    border: 1px solid var(--frame);
    border-radius: 3px;
    color: var(--text);
  }
  .open:hover {
    background: var(--sel);
  }
</style>
