<script lang="ts">
  import { ArrowUp, Square } from '@lucide/svelte'
  import { onMount, tick, untrack, type Snippet } from 'svelte'
  import Attachments from './Attachments.svelte'
  import Completions from './Completions.svelte'
  import { complete, edit as insertion, type Choice } from './lib/completion'
  import { Completer } from './lib/completions.svelte'
  import type { Conversation } from './lib/conversation.svelte'
  import { composer } from './lib/menus'
  import type { QuickOption, Session } from './lib/types'
  import { program } from './lib/programs'
  import { tray as trayOf } from './lib/uploads.svelte'

  let { talk, session, working, blocked, answered, onrespond, onsend, children }: {
    talk: Conversation
    session: Session
    working: boolean
    blocked: boolean
    answered: boolean
    onsend: () => void
    onrespond: (action: string) => Promise<boolean>
    /** Goes into the tab on top of the prompt. */
    children?: Snippet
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
  $effect(() => () => { clearTimeout(patience); clearTimeout(disarm) })
  /** Stopping takes a second press: the button is where Send was a moment ago. */
  let armed = $state(false)
  let disarm: ReturnType<typeof setTimeout>
  let filled = $derived(!!text.trim() || tray.items.length > 0)
  $effect(() => { if (!working || filled) armed = false })
  function press() {
    clearTimeout(disarm)
    armed = !armed
    if (armed) disarm = setTimeout(() => (armed = false), 3000)
    else void stop()
  }
  async function stop() {
    stopping = true
    clearTimeout(patience)
    // An agent may ignore it; then it can be pressed again
    if (await onrespond('interrupt')) patience = setTimeout(() => (stopping = false), 10_000)
    else stopping = false
  }

  let ready = $derived(!blocked && filled && tray.ready)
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
<div class="pill">
<div class="tab">{@render children?.()}</div>
<form style:--agent={session.color ?? program(session.agent)?.color} onmousedown={(event) => { if (event.target !== field && document.activeElement === field) event.preventDefault() }} onsubmit={(event) => { event.preventDefault(); void send() }}>
  <Completions {completer} id={listId} onchoose={choose_completion} />
  <Attachments {tray} />
  <textarea bind:this={field} bind:value={text} {onkeydown} {onpaste} oninput={look} onselectionchange={look} onblur={() => completer.close()}
    role="combobox" aria-autocomplete="list" aria-expanded={completer.open} aria-controls={completer.open ? listId : undefined}
    aria-activedescendant={completer.open ? `${listId}-${completer.active}` : undefined}
    rows="1" aria-label="Prompt" placeholder={blocked ? 'Answer the question first' : `Message ${session.label ?? session.agent}…`}></textarea>
  {#if working && !filled}
    <button type="button" class={['icon', 'stop', { armed, stopping }]} aria-label={stopping ? 'Stopping' : armed ? 'Stop: press again' : 'Stop'} title={armed ? 'Press again to stop the agent' : 'Stop the agent'} disabled={stopping} onclick={press}><Square fill="currentColor" />{#if stopping}Stopping{:else if armed}Stop{/if}</button>
  {:else}
    <button class="icon send" aria-label={working ? 'Queue' : 'Send'} title={tray.failed ? 'Remove or retry the failed upload first' : !tray.ready ? 'Uploading' : working ? 'Send once this turn is over' : 'Send'} disabled={!ready}><ArrowUp /></button>
  {/if}
</form>
</div>

<style>
  /* TermuxPP's prompt: a flat pill, and on its right end a tab for the panels that runs into it with a small curve */
  .pill { position: relative; --fill: light-dark(color-mix(in oklab, var(--text) 6%, var(--solid)), color-mix(in oklab, var(--text) 8%, var(--solid))); --knob: color-mix(in oklab, var(--text) 13%, var(--solid)); display: grid; min-width: 0; }
  .tab { display: none; }
  .tab:has(> :global(.chips)) { position: relative; display: block; justify-self: end; max-width: calc(100% - 3rem); padding: 0.4rem 0.5rem 0.15rem; border-radius: 1.4rem 1.4rem 0 0; background: var(--fill); }
  .tab::before { content: ''; position: absolute; bottom: 0; left: -0.85rem; width: 0.85rem; height: 0.85rem; background: radial-gradient(circle at 0 0, transparent 0.83rem, var(--fill) 0.87rem); }
  .tab:has(> :global(.chips)) + form { border-top-right-radius: 0; }
  form { position: relative; display: flex; flex-wrap: wrap; align-items: flex-end; gap: 0.15rem; padding: 4px; border-radius: 1.5rem; background: var(--fill); }
  textarea { flex: 1 1 0; min-width: 0; max-height: min(14rem, 32dvh); min-height: 2.5rem; padding: 0.5rem 0.4rem; line-height: 1.5rem; border: 0; background: none; outline: none; resize: none; field-sizing: content; }
  textarea::placeholder { overflow: hidden; color: var(--quiet); text-overflow: ellipsis; white-space: nowrap; opacity: 1; }
  form > :global(button.icon) { width: 2.5rem; min-height: 2.5rem; padding: 0; border: 0; border-radius: 1.25rem; }
  form > .send { --on: var(--agent, var(--link)); background: var(--on); color: oklch(from var(--on) clamp(0, (0.72 - l) * 1000, 1) 0 h); }
  form > .send:disabled { opacity: 0.4; }
  form > .stop { display: inline-flex; align-items: center; justify-content: center; gap: 0.4rem; background: #d9534f; color: #fff; font-weight: 650; transition: width 0.16s ease-out; }
  form > .stop :global(svg) { width: 0.95rem; height: 0.95rem; }
  form > .stop.armed { width: 6.5rem; }
  form > .stop.stopping { width: 7.5rem; opacity: 0.6; }
  @media (pointer: coarse) {
    form > :global(button.icon) { width: 2.75rem; min-height: 2.75rem; border-radius: 1.4rem; }
    textarea { min-height: 2.75rem; padding-block: 0.625rem; }
  }
  @media (forced-colors: active) { form { border: 1px solid; } }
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
