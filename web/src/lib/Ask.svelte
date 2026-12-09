<script lang="ts">
  import { answerTicket } from './api'
  import { answerText, askHint } from './question'
  import { age } from './usage'
  import Pane from './Pane.svelte'
  import type { Ticket } from './types'

  let { ticket }: { ticket: Ticket } = $props()

  let typed = $state('')
  let sending = $state(false)
  let error = $state('')

  const asked = $derived(
    ticket.question
      ? (() => {
          const ms = Date.parse(ticket.question.asked_at)
          if (Number.isNaN(ms)) return ''
          const a = age((Date.now() - ms) / 1000)
          return ` · ${a === 'now' ? 'just now' : a}`
        })()
      : '',
  )

  /** 1 to 9 on the ask box (not typing in the text field) sends that choice. */
  function onkeydown(e: KeyboardEvent) {
    if (e.defaultPrevented || e.ctrlKey || e.metaKey || e.altKey || sending) return
    if ((e.target as HTMLElement | null)?.tagName === 'TEXTAREA') return
    const n = /^[1-9]$/.test(e.key) ? Number(e.key) : 0
    const choices = ticket.question?.choices ?? []
    if (n === 0 || n > choices.length) return
    e.preventDefault()
    e.stopPropagation()
    void send(choices[n - 1])
  }

  /** Enter in the answer box adds a line; Cmd or Ctrl with Enter sends it. */
  function onanswerkey(e: KeyboardEvent) {
    if (e.key !== 'Enter' || !(e.metaKey || e.ctrlKey) || e.defaultPrevented || sending) return
    e.preventDefault()
    e.stopPropagation()
    void send(null)
  }

  async function send(choice: string | null) {
    const text = answerText(choice, typed)
    if (text === null) {
      error = 'Type an answer of 1 to 4000 characters.'
      return
    }
    sending = true
    error = ''
    try {
      await answerTicket(ticket.id, text)
      typed = ''
    } catch (e) {
      error = e instanceof Error ? e.message : String(e)
    } finally {
      sending = false
    }
  }
</script>

{#if ticket.status === 'needs_you' && ticket.question}
  {@const q = ticket.question}
  <!-- svelte-ignore a11y_no_static_element_interactions -->
  <div class="ask" {onkeydown}>
    <Pane title="the agent asks" tone="needs">
      <div class="in">
        <div class="meta">step {q.step}{asked}</div>
        <p class="question sans">{q.text}</p>
        {#if q.choices.length > 0}
          <div class="choices">
            {#each q.choices as choice, i (i)}
              <button type="button" class="choice" disabled={sending} onclick={() => send(choice)}
                ><span class="k">{i + 1}</span>{choice}</button
              >
            {/each}
          </div>
        {/if}
        <textarea
          class="sans"
          rows="2"
          placeholder="Or write your own answer…"
          aria-label="Your answer"
          bind:value={typed}
          onkeydown={onanswerkey}
          disabled={sending}
        ></textarea>
        <div class="foot">
          <span class="hint">{askHint(q.choices.length)}</span>
          <button type="button" class="send" disabled={sending} onclick={() => send(null)}>send ⌘⏎</button>
        </div>
        {#if error}<p class="error" role="alert">{error}</p>{/if}
      </div>
    </Pane>
  </div>
{/if}

<style>
  .ask {
    min-width: 0;
  }
  .in {
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: 14px 12px 10px;
  }
  .meta,
  .hint {
    font-size: 12px;
    color: var(--faint);
  }
  .question {
    margin: 0;
    font-size: 15px;
    color: var(--bright);
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  .choices {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
  }
  .choice,
  .send {
    display: inline-flex;
    gap: 8px;
    padding: 5px 12px;
    border: 1px solid var(--frame);
    border-radius: 3px;
    color: var(--bright);
    text-align: left;
    overflow-wrap: anywhere;
  }
  .choice .k {
    color: var(--faint);
  }
  .choice:hover,
  .choice:focus-visible {
    border-color: var(--needs);
  }
  .send {
    border-color: var(--needs);
    color: var(--needs);
  }
  .foot {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }
  button:disabled {
    opacity: 0.5;
    cursor: not-allowed;
  }
  textarea {
    width: 100%;
    box-sizing: border-box;
    min-height: 56px;
    padding: 8px 10px;
    font-size: 14px;
    line-height: 1.5;
    color: var(--bright);
    background: none;
    border: 1px solid var(--frame);
    border-radius: 3px;
    resize: vertical;
  }
  textarea::placeholder {
    color: var(--faint);
  }
  .error {
    margin: 0;
    font-size: 12px;
    color: var(--fail);
    overflow-wrap: anywhere;
  }
</style>
