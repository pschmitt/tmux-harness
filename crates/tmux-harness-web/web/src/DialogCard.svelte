<script lang="ts">
  import { TriangleAlert, Send, X } from '@lucide/svelte'
  import { onMount, tick } from 'svelte'
  import { fly } from 'svelte/transition'
  import { motion } from './lib/prefs.svelte'
  import type { Dialog } from './lib/types'

  /** `still`: it was seen already, or is only to look at, so it does not fly in. */
  let { dialog, still = false, onrespond }: { dialog: Dialog; still?: boolean; onrespond: (action: string, more?: object) => Promise<boolean> } = $props()

  let busy = $state(false)
  /** As for the rows of the list: a double press meant for the question before must not answer this one. */
  let moving = $state(true)
  let release: ReturnType<typeof setTimeout>
  let box: HTMLElement
  onMount(() => {
    const timer = setTimeout(() => (moving = false), 600)
    return () => {
      clearTimeout(timer)
      clearTimeout(release)
    }
  })
  /** Per question: the chosen keys, and the text of an answer of one's own. */
  let chosen = $state<Record<number, string[]>>({})
  let written = $state<Record<number, string>>({})

  let questions = $derived(dialog.questions ?? [])
  let done = $derived(questions.filter((_, i) => chosen[i]?.length || written[i]?.trim()).length)
  let complete = $derived(done === questions.length)

  async function answer(action: string, more: object = {}) {
    if (busy || moving) return
    busy = true
    // The id keeps the answer from reaching a question that came up since
    const sent = await onrespond(action, { dialogId: dialog.id, ...more })
    // Off until the question changes; asked again if the agent did not take it
    if (sent) release = setTimeout(() => (busy = false), 4000)
    else busy = false
  }
  /** 1 to 9 choose, unless one is writing. */
  function digit(event: KeyboardEvent) {
    if (event.defaultPrevented || event.repeat || event.ctrlKey || event.metaKey || event.altKey || !/^[1-9]$/.test(event.key)) return
    const at = event.target as HTMLElement
    if (document.querySelector('dialog[open]') || at.closest?.('.xterm, select, [contenteditable]')) return
    if (at instanceof HTMLTextAreaElement && at.value) return
    if (at instanceof HTMLInputElement && !['radio', 'checkbox'].includes(at.type) && at.value) return
    const n = Number(event.key) - 1
    let choice: HTMLElement | undefined
    if (questions.length) {
      const sets = [...box.querySelectorAll('fieldset')]
      const focused = sets.findIndex((set) => set.contains(at))
      const open = questions.findIndex((_, i) => !chosen[i]?.length && !written[i]?.trim())
      const i = focused >= 0 && (questions[focused]!.multiSelect || open < 0) ? focused : Math.max(open, 0)
      choice = sets[i]?.querySelectorAll<HTMLInputElement>('label input')[n]
    } else if (dialog.options.length) choice = box.querySelectorAll<HTMLButtonElement>('.options button')[n]
    if (!choice) return
    event.preventDefault()
    if (moving || busy) return
    choice.click()
    // With all answered, Enter sends it
    if (questions.length) void tick().then(() => complete && choice.focus())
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

<svelte:window onkeydown={digit} />

<section bind:this={box} data-question aria-label="The agent asks" in:fly={{ y: 30, duration: still ? 0 : motion(320) }}>
  {#if questions.length}
    <form onsubmit={submit}>
      {#each questions as q, i}
        <fieldset disabled={busy || moving}>
          <legend>{q.question}</legend>
          {#each q.options as option, n (option.key)}
            <label>
              <input type={q.multiSelect ? 'checkbox' : 'radio'} name="q{i}" checked={chosen[i]?.includes(option.key) ?? false} onchange={() => pick(i, option.key, q.multiSelect)} />
              {#if n < 9}<kbd aria-hidden="true">{n + 1}</kbd>{/if}
              <span>{option.label}{option.recommended ? ' (recommended)' : ''}{#if option.description}<small>{option.description}</small>{/if}</span>
            </label>
          {/each}
          <input type="text" aria-label="Your own answer to: {q.question}" placeholder={q.options.length ? 'Or write your own answer' : 'Your answer'} bind:value={written[i]} oninput={() => (chosen[i] = [])} />
        </fieldset>
      {/each}
      <div class="buttons">
        <button class="primary" disabled={busy || moving || !complete}><Send />Answer</button>
        <button type="button" disabled={busy || moving} onclick={() => answer('deny')}><X />Decline to answer</button>
        {#if busy}<span class="sending" role="status">Sending answer</span>
        {:else if questions.length > 1 && !complete}<span class="sending" role="status">{done} of {questions.length} answered</span>{/if}
      </div>
    </form>
  {:else}
    {#if dialog.title}<h3>{dialog.title}</h3>{/if}
    {#if dialog.detail?.length}<pre>{dialog.detail.join('\n')}</pre>{/if}
    {#if dialog.warning}<p class="warning"><TriangleAlert />{dialog.warning}</p>{/if}
    <p>{dialog.question}</p>
    <div class="options">
      {#each dialog.options as option, i (option.key)}
        <button class={{ primary: i === 0 }} disabled={busy || moving} onclick={() => answer(`option:${option.key}`)}>{#if i < 9}<kbd aria-hidden="true">{i + 1}</kbd>{/if}{option.label}</button>
      {:else}
        <button disabled={busy || moving} onclick={() => answer('escape')}><X />Cancel this</button>
      {/each}
    </div>
    {#if busy}<p class="sending" role="status">Sending answer</p>{/if}
  {/if}
</section>

<style>
  section { --pad: 1.1rem; min-height: 0; overflow-y: auto; padding: var(--pad) 1.25rem; border: 1.5px solid var(--waiting); border-radius: 20px; background: linear-gradient(color-mix(in oklab, var(--waiting) 10%, transparent), transparent), var(--solid); box-shadow: 0 0 3rem -1rem var(--waiting); }
  h3 { font-size: 1.05rem; color: var(--waiting); }
  pre { max-height: 14rem; margin: 0.6rem 0; padding: 0.75rem 1rem; overflow: auto; border-radius: 14px; background: var(--well); font-size: 0.9rem; }
  .warning { display: flex; gap: 0.5rem; margin-bottom: 0.6rem; color: var(--waiting); }
  .warning :global(svg) { flex: none; width: 1.1rem; height: 1.1rem; margin-top: 0.2rem; }
  .options { display: grid; gap: 0.45rem; margin-top: 0.8rem; }
  .options button { justify-content: flex-start; text-align: left; overflow-wrap: anywhere; }
  /* A long form keeps its buttons in reach */
  .buttons { display: flex; flex-wrap: wrap; align-items: center; gap: 0.5rem; position: sticky; bottom: calc(-1 * var(--pad)); margin-bottom: calc(-1 * var(--pad)); padding-block: 0.5rem var(--pad); background: var(--solid); }
  .sending { color: var(--quiet); font-size: 0.85rem; }
  p.sending { margin-top: 0.4rem; }
  kbd { flex: none; }
  .options button kbd { background: color-mix(in oklab, var(--well) 70%, transparent); color: inherit; }
  @media not (pointer: fine) { kbd { display: none; } }
  form { display: grid; gap: 1.2rem; }
  fieldset { display: grid; gap: 0.4rem; min-width: 0; margin: 0; padding: 0; border: 0; }
  legend { margin-bottom: 0.5rem; padding: 0; font-size: 1.05rem; font-weight: 650; }
  label { display: flex; gap: 0.7rem; padding: 0.6rem 0.9rem; border: 1px solid var(--edge); border-radius: 14px; cursor: pointer; transition: border-color 0.15s, background 0.15s; }
  label:hover { border-color: var(--waiting); }
  label:has(:checked) { border-color: var(--waiting); background: color-mix(in oklab, var(--waiting) 13%, transparent); }
  label input { margin-top: 0.3rem; accent-color: var(--waiting); }
  small { display: block; color: var(--quiet); font-size: 0.89rem; }
  label kbd { align-self: flex-start; margin-top: 0.15rem; }
  /* Room between the choices, so a thumb hits the one it means */
  @media (pointer: coarse) {
    .options, fieldset, .buttons { gap: 0.65rem; }
  }
  @media (max-width: 50rem) {
    section { --pad: 0.75rem; padding-inline: 0.75rem; }
    form { gap: 0.9rem; }
    legend { margin-bottom: 0.35rem; font-size: 1rem; }
    label { padding: 0.5rem 0.75rem; }
    pre { max-height: min(14rem, 20dvh); margin-block: 0.4rem; padding: 0.5rem 0.75rem; }
    .options { margin-top: 0.5rem; }
  }
</style>
