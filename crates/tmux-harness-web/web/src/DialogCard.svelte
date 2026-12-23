<script lang="ts">
  import { fly } from 'svelte/transition'
  import { motion } from './lib/prefs.svelte'
  import type { Dialog } from './lib/types'

  let { dialog, onrespond }: { dialog: Dialog; onrespond: (action: string, more?: object) => Promise<void> } = $props()

  let busy = $state(false)
  /** Per question: the chosen keys, and the text of an answer of one's own. */
  let chosen = $state<Record<number, string[]>>({})
  let written = $state<Record<number, string>>({})

  let questions = $derived(dialog.questions ?? [])
  let complete = $derived(questions.every((_, i) => chosen[i]?.length || written[i]?.trim()))

  async function answer(action: string, more: object = {}) {
    busy = true
    // The id keeps the answer from reaching a question that came up since
    await onrespond(action, { dialogId: dialog.id, ...more })
    busy = false
  }
  function submit(event: SubmitEvent) {
    event.preventDefault()
    const answers = questions.map((_, question) => {
      const text = written[question]?.trim()
      return text ? { question, text } : { question, options: chosen[question] ?? [] }
    })
    void answer('answers', { answers })
  }
  function pick(i: number, key: string, many: boolean) {
    written[i] = ''
    const had = chosen[i] ?? []
    chosen[i] = !many ? [key] : had.includes(key) ? had.filter((k) => k !== key) : [...had, key]
  }
</script>

<section aria-label="The agent asks" in:fly={{ y: 30, duration: motion(320) }}>
  {#if questions.length}
    <form onsubmit={submit}>
      {#each questions as q, i}
        <fieldset disabled={busy}>
          <legend>{q.question}</legend>
          {#each q.options as option (option.key)}
            <label>
              <input type={q.multiSelect ? 'checkbox' : 'radio'} name="q{i}" checked={chosen[i]?.includes(option.key) ?? false} onchange={() => pick(i, option.key, q.multiSelect)} />
              <span>{option.label}{option.recommended ? ' (recommended)' : ''}{#if option.description}<small>{option.description}</small>{/if}</span>
            </label>
          {/each}
          <input type="text" aria-label="Your own answer to: {q.question}" placeholder={q.options.length ? 'Or write your own answer' : 'Your answer'} bind:value={written[i]} oninput={() => (chosen[i] = [])} />
        </fieldset>
      {/each}
      <div class="buttons">
        <button class="primary" disabled={busy || !complete}>Answer</button>
        <button type="button" disabled={busy} onclick={() => answer('deny')}>Decline to answer</button>
      </div>
    </form>
  {:else}
    {#if dialog.title}<h3>{dialog.title}</h3>{/if}
    {#if dialog.detail?.length}<pre>{dialog.detail.join('\n')}</pre>{/if}
    <p>{dialog.question}</p>
    <div class="options">
      {#each dialog.options as option, i (option.key)}
        <button class={{ primary: i === 0 }} disabled={busy} onclick={() => answer(`option:${option.key}`)}>{option.label}</button>
      {:else}
        <button disabled={busy} onclick={() => answer('escape')}>Cancel this</button>
      {/each}
    </div>
  {/if}
</section>

<style>
  section { min-height: 0; overflow-y: auto; padding: 1.1rem 1.25rem; border: 1.5px solid var(--waiting); border-radius: 20px; background: linear-gradient(color-mix(in oklab, var(--waiting) 10%, transparent), transparent), var(--solid); box-shadow: 0 0 3rem -1rem var(--waiting); }
  h3 { font-size: 1.05rem; color: var(--waiting); }
  pre { max-height: 14rem; margin: 0.6rem 0; padding: 0.75rem 1rem; overflow: auto; border-radius: 14px; background: var(--well); font-size: 0.9rem; }
  .options { display: grid; gap: 0.45rem; margin-top: 0.8rem; }
  .options button { justify-content: flex-start; text-align: left; overflow-wrap: anywhere; }
  .buttons { display: flex; flex-wrap: wrap; gap: 0.5rem; }
  form { display: grid; gap: 1.2rem; }
  fieldset { display: grid; gap: 0.4rem; min-width: 0; margin: 0; padding: 0; border: 0; }
  legend { margin-bottom: 0.5rem; padding: 0; font-size: 1.05rem; font-weight: 650; }
  label { display: flex; gap: 0.7rem; padding: 0.6rem 0.9rem; border: 1px solid var(--edge); border-radius: 14px; cursor: pointer; transition: border-color 0.15s, background 0.15s; }
  label:hover { border-color: var(--waiting); }
  label:has(:checked) { border-color: var(--waiting); background: color-mix(in oklab, var(--waiting) 13%, transparent); }
  label input { margin-top: 0.3rem; accent-color: var(--waiting); }
  small { display: block; color: var(--quiet); font-size: 0.89rem; }
</style>
