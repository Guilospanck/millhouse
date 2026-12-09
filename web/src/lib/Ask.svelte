<script lang="ts">
  import { answerTicket } from './api'
  import { answerText } from './question'
  import type { Ticket } from './types'

  let { ticket }: { ticket: Ticket } = $props()

  let typed = $state('')
  let sending = $state(false)
  let error = $state('')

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
  <div class="ask">
    <p class="question">{ticket.question.text}</p>
    {#if ticket.question.choices.length > 0}
      <div class="choices">
        {#each ticket.question.choices as choice, i (i)}
          <button type="button" class="choice" disabled={sending} onclick={() => send(choice)}
            >{choice}</button
          >
        {/each}
      </div>
    {/if}
    <textarea
      rows="2"
      placeholder="Your answer"
      aria-label="Your answer"
      bind:value={typed}
      disabled={sending}
    ></textarea>
    <button type="button" class="send" disabled={sending} onclick={() => send(null)}>Send</button>
    {#if error}<p class="error" role="alert">{error}</p>{/if}
  </div>
{/if}

<style>
  .ask {
    display: flex;
    flex-direction: column;
    gap: 0.4rem;
    padding: 0.6rem 0.7rem;
    border: 1px solid var(--accent);
    border-radius: 6px;
    background: var(--card);
    min-width: 0;
  }
  .question {
    margin: 0;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  .choices {
    display: flex;
    flex-direction: column;
    gap: 0.3rem;
  }
  .choice,
  .send {
    padding: 0.3rem 0.5rem;
    border: 1px solid var(--border);
    border-radius: 6px;
    background: var(--card);
    color: inherit;
    font: inherit;
    text-align: left;
    overflow-wrap: anywhere;
    cursor: pointer;
  }
  .send {
    align-self: flex-start;
  }
  .choice:hover,
  .send:hover {
    border-color: var(--accent);
  }
  textarea {
    width: 100%;
    box-sizing: border-box;
    font: inherit;
    resize: vertical;
  }
  .error {
    margin: 0;
    font-size: 0.78rem;
    color: var(--fail);
    overflow-wrap: anywhere;
  }
</style>
