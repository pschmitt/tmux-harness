<script lang="ts">
  import { ArrowUp, ListPlus, Square } from '@lucide/svelte'
  import { onMount, tick, untrack } from 'svelte'
  import Attachments from './Attachments.svelte'
  import Completions from './Completions.svelte'
  import { complete, edit as insertion, type Choice } from './lib/completion'
  import { Completer } from './lib/completions.svelte'
  import type { Conversation } from './lib/conversation.svelte'
  import { composer } from './lib/menus'
  import type { QuickOption, Session } from './lib/types'
  import { tray as trayOf } from './lib/uploads.svelte'

  let { talk, session, working, blocked, answered, onrespond, onsend }: {
    talk: Conversation
    session: Session
    working: boolean
    blocked: boolean
    answered: boolean
    onsend: () => void
    onrespond: (action: string) => Promise<boolean>
  } = $props()

  const key = untrack(() => `draft:${session.id}`)
  let text = $state(localStorage.getItem(key) ?? '')
  let problem = $state('')
  /** The terminal's draft that the text here was taken from. */
  let taken = $state<string>()

  $effect(() => {
    if (text) localStorage.setItem(key, text)
    else localStorage.removeItem(key)
  })
  // With a keyboard Enter sends; on a touch screen it is the only way to a new line
  const enterSends = matchMedia('(pointer: fine)').matches

  const tray = untrack(() => trayOf(talk.id))
  const completer = untrack(() => new Completer(talk.id, () => session.agent))
  const listId = `completions-${Math.random().toString(36).slice(2)}`
  let field: HTMLTextAreaElement

  // Ready to write on a laptop; on a phone that would open the keyboard
  onMount(() => {
    if (enterSends && !document.querySelector('dialog[open]')) field.focus({ preventScroll: true })
  })

  let stopping = $state(false)
  let patience: ReturnType<typeof setTimeout>
  $effect(() => { if (!working) stopping = false })
  $effect(() => () => clearTimeout(patience))
  async function stop() {
    stopping = true
    clearTimeout(patience)
    // An agent may ignore it; then it can be pressed again
    if (await onrespond('interrupt')) patience = setTimeout(() => (stopping = false), 10_000)
    else stopping = false
  }

  let ready = $derived(!blocked && (!!text.trim() || tray.items.length > 0) && tray.ready)
  let quick = $derived(!working && !blocked && !answered && !text && !tray.items.length ? (session.options ?? []) : [])

  async function send(prompt = text) {
    if ((!prompt.trim() && !tray.items.length) || !tray.ready || blocked) return
    completer.close()
    const files = tray.take()
    const replaces = taken
    text = problem = ''
    taken = undefined
    onsend()
    const failed = await talk.send(prompt.trim(), replaces, files)
    if (!failed) return
    problem = failed
    tray.restore(files)
    // Not over what was typed since
    if (text && prompt) text = `${prompt}\n${text}`
    else text ||= prompt
    taken = replaces
  }
  // For the menu of an earlier prompt. Not over what is being written
  $effect(() => {
    composer.put = (prompt) => {
      text = text ? `${text}\n${prompt}` : prompt
      void tick().then(() => field.focus())
    }
    return () => (composer.put = undefined)
  })
  function look() {
    if (document.activeElement !== field) return
    if (field.selectionStart !== field.selectionEnd) completer.close()
    else completer.update(field.value, field.selectionStart)
  }
  function choose_completion(choice: Choice) {
    const at = completer.at
    if (!at) return
    const done = insertion(text, at, choice)
    text = done.text
    if (choice.kind !== 'dir') completer.close()
    field.focus()
    void tick().then(() => {
      field.setSelectionRange(done.caret, done.caret)
      look()
    })
  }
  /** The keys of the list, while there is one. */
  function completing(event: KeyboardEvent) {
    if (!completer.open || event.isComposing || event.ctrlKey || event.metaKey || event.altKey) return false
    if (event.key === 'Escape') completer.dismiss()
    else if (event.key === 'ArrowDown') completer.move(1)
    else if (event.key === 'ArrowUp') completer.move(-1)
    else if ((event.key === 'Tab' || event.key === 'Enter') && !event.shiftKey) {
      const choice = completer.choices[completer.active]!
      // A late list is not what was typed, and a word that is whole already is meant to be sent
      if (event.key === 'Enter' && (!completer.fresh || complete(text, completer.at!, choice))) return false
      if (completer.fresh) choose_completion(choice)
    } else return false
    event.preventDefault()
    event.stopPropagation()
    return true
  }
  function onpaste(event: ClipboardEvent) {
    const files = [...(event.clipboardData?.files ?? [])]
    // Office programs put a picture of the text next to it; then the text is meant
    const words = event.clipboardData?.getData('text/plain').trim()
    if (!files.length || (words && !files.some((f) => words.includes(f.name)))) return
    event.preventDefault()
    tray.add(files)
  }
  function onkeydown(event: KeyboardEvent) {
    if (completing(event)) return
    // Out of an empty prompt, to the page's keys
    if (event.key === 'Escape' && !text) return field.blur()
    if (event.key !== 'Enter' || event.isComposing || event.shiftKey) return
    if (!enterSends && !event.ctrlKey && !event.metaKey) return
    event.preventDefault()
    if (ready) void send()
  }
  function choose(option: QuickOption) {
    if (option.action === 'send') void send(option.value)
    else void onrespond(option.value)
  }
  function edit() {
    taken = text = talk.terminalDraft
  }
</script>

{#if talk.terminalDraft && !text && taken === undefined}
  <div class="draft">
    <span>Unsent in the terminal: {talk.terminalDraft}</span>
    <button class="plain" onclick={edit}>Edit here</button>
  </div>
{/if}
{#if quick.length}
  <div class="quick">
    {#each quick as option (option.value)}<button onclick={() => choose(option)}>{option.label}</button>{/each}
  </div>
{/if}
{#if problem}<p class="problem" role="alert">{problem}</p>{/if}
<!-- A press on a button leaves the focus, and with it a phone's keyboard, where it is -->
<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
<form class={{ live: working }} onmousedown={(event) => { if (event.target !== field && document.activeElement === field) event.preventDefault() }} onsubmit={(event) => { event.preventDefault(); void send() }}>
  <Completions {completer} id={listId} onchoose={choose_completion} />
  <Attachments {tray} />
  <textarea bind:this={field} bind:value={text} {onkeydown} {onpaste} oninput={look} onselectionchange={look} onblur={() => completer.close()}
    role="combobox" aria-autocomplete="list" aria-expanded={completer.open} aria-controls={completer.open ? listId : undefined}
    aria-activedescendant={completer.open ? `${listId}-${completer.active}` : undefined}
    rows="1" aria-label="Prompt" placeholder={blocked ? 'Answer the question first' : `Write to ${session.label ?? session.agent}`}></textarea>
  {#if working}<button type="button" class={['icon', 'stop', { stopping }]} aria-label={stopping ? 'Stopping' : 'Stop'} title="Stop the agent" disabled={stopping} onclick={stop}>{#if stopping}Stopping{:else}<Square />{/if}</button>{/if}
  <button class="primary icon" aria-label={working ? 'Queue' : 'Send'} title={tray.failed ? 'Remove or retry the failed upload first' : !tray.ready ? 'Uploading' : working ? 'Send once this turn is over' : 'Send'} disabled={!ready}>{#if working}<ListPlus />{:else}<ArrowUp />{/if}</button>
</form>

<style>
  @property --angle { syntax: '<angle>'; inherits: false; initial-value: 0deg; }
  form { position: relative; display: flex; flex-wrap: wrap; align-items: flex-end; gap: 0.25rem; padding: 0.25rem; border: 1.5px solid transparent; border-radius: 18px; background: linear-gradient(var(--solid), var(--solid)) padding-box, linear-gradient(var(--edge), var(--edge)) border-box; box-shadow: var(--shadow); }
  form:focus-within { background: linear-gradient(var(--solid), var(--solid)) padding-box, linear-gradient(120deg, var(--link), var(--blue)) border-box; }
  form.live { background: linear-gradient(var(--solid), var(--solid)) padding-box, conic-gradient(from var(--angle), var(--edge) 55%, var(--link), var(--blue), var(--edge)) border-box; animation: orbit 3.5s linear infinite; }
  @keyframes orbit { to { --angle: 360deg; } }
  textarea { flex: 1 1 0; min-width: 0; max-height: min(14rem, 32dvh); min-height: 2.25rem; padding: 0.35rem 0.4rem; line-height: 1.5rem; border: 0; background: none; outline: none; resize: none; field-sizing: content; }
  form > :global(button.icon) { width: 2.25rem; min-height: 2.25rem; border-radius: 13px; }
  @media (pointer: coarse) {
    form > :global(button.icon) { width: 2.5rem; min-height: 2.5rem; }
    textarea { min-height: 2.5rem; padding-block: 0.5rem; }
  }
  /* Not to be hit when meaning to queue */
  form > .stop { margin-right: 0.5rem; }
  form > .stop.stopping { width: auto; padding-inline: 0.6rem; font-size: 0.85rem; }
  .quick { display: flex; flex-wrap: wrap; gap: 0.45rem; }
  .quick button { border-radius: 999px; }
  @media (max-width: 50rem) {
    .quick { flex-wrap: nowrap; overflow-x: auto; scrollbar-width: none; }
    .quick button { flex: none; }
  }
  .draft { display: flex; align-items: center; gap: 0.5rem; color: var(--quiet); font-size: 0.92rem; }
  .draft span { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .draft button { color: var(--link); white-space: nowrap; }
</style>
