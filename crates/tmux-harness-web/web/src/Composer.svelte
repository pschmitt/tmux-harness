<script lang="ts">
  import { ArrowUp, Eraser, Mic, Pencil, Square } from '@lucide/svelte'
  import { onMount, tick, untrack } from 'svelte'
  import Attachments from './Attachments.svelte'
  import { pastedImages } from './lib/paste'
  import Controls from './Controls.svelte'
  import Completions from './Completions.svelte'
  import { complete, edit as insertion, type Choice } from './lib/completion'
  import { Completer } from './lib/completions.svelte'
  import type { Conversation } from './lib/conversation.svelte'
  import { canDictate, Dictation } from './lib/dictation.svelte'
  import Field from './Field.svelte'
  import { callOff, firstOf, taken as firstTaken } from './lib/first.svelte'
  import { composer } from './lib/menus'
  import { prefs } from './lib/prefs.svelte'
  import { withQuote } from './lib/quote'
  import type { QuickOption, Session } from './lib/types'
  import { program } from './lib/programs'
  import { tray as trayOf } from './lib/uploads.svelte'

  let { talk, session, phase, working, blocked, answered, onrespond, onsend, onback }: {
    talk: Conversation
    session: Session
    phase?: string
    working: boolean
    blocked: boolean
    answered: boolean
    onsend: () => void
    /** Takes back the last prompt that waits; false when none does. */
    onback: () => boolean
    onrespond: (action: string) => Promise<boolean>
  } = $props()

  const key = untrack(() => `draft:${session.id}`)
  let text = $state(localStorage.getItem(key) ?? '')
  let problem = $state('')
  /** It is only a draft in the terminal that is in the way: how the prompt was to go. */
  let hindered = $state.raw<{ note: string; now?: boolean }>()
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
  let field: Field
  const voice = new Dictation()
  $effect(() => () => voice.drop())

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
  let attachments: Attachments
  let disarm: ReturnType<typeof setTimeout>
  let tall = $derived(prefs.promptBox === 'traditional')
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

  /** What the conversation was started with, while the agent does not take it yet. */
  let first = $derived(firstOf(session.paneId))
  $effect(() => {
    if (!first || first.waiting) return
    const { text: back, note } = first
    untrack(() => {
      text = text ? `${back}\n${text}` : back
      problem = note
      firstTaken(session.paneId)
    })
  })

  let ready = $derived(!first && !blocked && filled && !tray.failed)
  let quick = $derived(!first && !working && !blocked && !answered && !text && !tray.items.length ? (session.options ?? []) : [])

  /** `now`: into the running turn, not after it. `force`: over a draft in the terminal. */
  async function send(prompt = text, now?: boolean, force?: boolean) {
    if ((!prompt.trim() && !tray.items.length) || tray.failed || blocked || first) return
    completer.close()
    voice.drop()
    const files = tray.take()
    const replaces = taken
    text = problem = ''
    taken = hindered = undefined
    onsend()
    const failed = await talk.send(prompt.trim(), replaces, files, now, force)
    if (!failed) return
    problem = failed.note
    hindered = failed.draft ? { note: problem, now } : undefined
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
    // While a question is open the box is not there
    composer.quote = blocked ? undefined : (part) => {
      text = withQuote(text, part)
      void tick().then(() => {
        field.focus()
        field.select(text.length)
      })
    }
    composer.attach = blocked ? undefined : (file) => {
      tray.add([file])
      if (!matchMedia('(pointer: coarse)').matches) void tick().then(() => field.focus())
    }
    return () => (composer.put = composer.quote = composer.attach = undefined)
  })
  function look() {
    if (!field.focused()) return
    const [from, to] = field.caret()
    if (from !== to) completer.close()
    else completer.update(text, from)
  }
  function choose_completion(choice: Choice) {
    const at = completer.at
    if (!at) return
    const done = insertion(text, at, choice)
    text = done.text
    if (choice.kind !== 'dir') completer.close()
    field.focus()
    void tick().then(() => {
      field.select(done.caret)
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
  /** What waits goes to the running turn. */
  async function sendQueued() {
    problem = ''
    problem = (await talk.sendQueued()) ?? ''
  }
  function onkeydown(event: KeyboardEvent) {
    if (completing(event)) return
    if (event.altKey && !event.ctrlKey && !event.metaKey && !event.shiftKey && event.code === 'KeyM') {
      event.preventDefault()
      if (event.repeat) return
      if (filled) {
        if (ready) void send(text, working || undefined)
      } else if (talk.pane?.queued) void sendQueued()
      return
    }
    // By its place: with Option a Mac types another letter
    if (event.altKey && !event.ctrlKey && !event.metaKey && !event.shiftKey && (event.code === 'KeyV' || event.code === 'KeyU')) {
      event.preventDefault()
      if (event.repeat) return
      if (event.code === 'KeyU') attachments.choose()
      else void pastedImages().then((files) => tray.add(files))
      return
    }
    // As in the agents' own prompts
    if (event.key === 'ArrowUp' && !filled && !text && !event.repeat && !event.isComposing && !event.altKey && !event.ctrlKey && !event.metaKey && !event.shiftKey && onback()) return event.preventDefault()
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
  function dictate() {
    if (voice.on) return voice.stop()
    problem = ''
    const before = text && !/\s$/.test(text) ? `${text} ` : text
    voice.start((words) => (text = before + words), (reason) => (problem = reason))
  }
  function edit() {
    taken = text = talk.terminalDraft
  }
</script>

{#if talk.terminalDraft && !text && taken === undefined}
  <div class="draft">
    <span>Unsent in the terminal: {talk.terminalDraft}</span>
    <button class="plain" onclick={edit}><Pencil />Edit here</button>
  </div>
{/if}
{#if first?.waiting}
  <div class="draft" role="status">
    <span>{first.note ? 'Taking it back' : `Sent once ${session.label ?? 'the agent'} is ready`}: {first.text}</span>
    {#if !first.note}<button class="plain" onclick={() => callOff(session.paneId)}><Pencil />Edit</button>{/if}
  </div>
{/if}
{#if quick.length}
  <div class="quick">
    {#each quick as option (option.value)}<button onclick={() => choose(option)}>{option.label}</button>{/each}
  </div>
{/if}
{#if problem}
  <div class="refused">
    <p class="problem" role="alert">{problem}{#if hindered?.note === problem && talk.terminalDraft}<q>{talk.terminalDraft}</q>{/if}</p>
    {#if hindered?.note === problem}<button disabled={!ready} title="Erases the draft in the terminal and sends this instead" onclick={() => void send(text, hindered?.now, true)}><Eraser />Erase it and send</button>{/if}
  </div>
{/if}
<!-- A press on a button leaves the focus, and with it a phone's keyboard, where it is -->
<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
<!-- svelte-ignore a11y_no_static_element_interactions -->
<div class={['pill', { tall }]} onmousedown={(event) => { if (!field.contains(event.target) && field.focused()) event.preventDefault() }}>
<form style:--agent={session.color ?? program(session.agent)?.color} onsubmit={(event) => { event.preventDefault(); void send() }}>
  <Completions {completer} id={listId} onchoose={choose_completion} />
  <Attachments bind:this={attachments} {tray} />
  <Field bind:this={field} bind:value={text} {onkeydown} {onpaste} onlook={look} onblur={() => completer.close()}
    role="combobox" aria-autocomplete="list" aria-expanded={completer.open} aria-controls={completer.open ? listId : undefined}
    aria-activedescendant={completer.open ? `${listId}-${completer.active}` : undefined}
    aria-label="Prompt" placeholder={voice.on ? 'Listening…' : blocked ? 'Answer the question first' : `Message ${session.label ?? session.agent}…`} />
  {#if canDictate() && (voice.on || (!filled && !armed && !stopping))}
    <button type="button" class={['icon', 'mic', { hearing: voice.on }]} aria-label={voice.on ? 'Stop listening' : 'Voice input'} title={voice.on ? 'Stop listening' : 'Voice input'} aria-pressed={voice.on} disabled={blocked} onclick={dictate}><Mic /></button>
  {/if}
  {#if working && !filled}
    <button type="button" class={['icon', 'stop', { armed, stopping }]} aria-label={stopping ? 'Stopping' : armed ? 'Stop: press again' : 'Stop'} title={armed ? 'Press again to stop the agent' : 'Stop the agent'} disabled={stopping} onclick={press}><Square fill="currentColor" />{#if stopping}Stopping{:else if armed}Stop{/if}</button>
  {:else}
    <button class="icon send" aria-label={working ? 'Queue' : 'Send'} title={tray.failed ? 'Remove or retry the failed upload first' : working ? 'Send once this turn is over (Alt M: now)' : 'Send'} disabled={!ready}><ArrowUp /></button>
  {/if}
</form>
<!-- Not in the form: its buttons are none of the form's, and the pickers have forms of their own -->
{#if tall}<Controls {session} {phase} inside />{/if}
</div>

<style>
  /* TermuxPP's prompt, with its measures: a flat pill, a tone above the page */
  .pill {
    --fill: light-dark(color-mix(in srgb, var(--text) 5%, var(--page)), color-mix(in srgb, var(--text) 7%, var(--page)));
    --knob: light-dark(color-mix(in srgb, var(--text) 12%, var(--page)), color-mix(in srgb, var(--text) 16%, var(--page)));
    --tone: light-dark(color-mix(in srgb, var(--link) 14%, var(--page)), color-mix(in srgb, var(--link) 24%, var(--page)));
    position: relative; display: grid; min-width: 0;
  }
  form { position: relative; display: flex; flex-wrap: wrap; align-items: flex-end; padding: 4px 4px 4px 6px; border-radius: 1.5rem; background: var(--fill); }
  form > :global(button.icon) { position: relative; width: 2.5rem; min-height: 2.5rem; padding: 0; border: 0; border-radius: 1.25rem; }
  form > :global(button.icon)::after { content: ''; position: absolute; inset: -0.25rem 0; }
  /* Smaller than the others, as it is there all the time */
  form > :global(button.attach) { width: 2.25rem; min-height: 2.25rem; margin: 0.125rem 0.375rem 0.125rem 0.125rem; }
  form > .mic { background: none; color: var(--quiet); }
  form > .mic:hover:not(:disabled) { color: var(--text); }
  form > .mic.hearing { background: var(--tone); color: var(--link); animation: hear 1.4s ease-in-out infinite alternate; }
  @keyframes hear { to { box-shadow: 0 0 0 0.3rem color-mix(in oklab, var(--link) 22%, transparent); } }
  form > :is(.send, .stop) { margin-left: 2px; }
  form > .send { --on: var(--agent, var(--link)); background: var(--on); color: oklch(from var(--on) clamp(0, (0.72 - l) * 1000, 1) 0 h); }
  form > :is(.send, .mic) :global(svg) { width: 1.3rem; height: 1.3rem; }
  form > .send:disabled { opacity: 0.4; }
  form > .stop { display: inline-flex; align-items: center; justify-content: center; gap: 0.4rem; background: #d9534f; color: #fff; font-weight: 650; transition: width 0.16s ease-out; }
  form > .stop :global(svg) { width: 0.95rem; height: 0.95rem; }
  form > .stop.armed { width: 6.5rem; }
  form > .stop.stopping { width: 7.5rem; opacity: 0.6; }
  @media (pointer: coarse) {
    form > :global(button.icon) { margin-bottom: 2px; }
    form > :global(button.attach) { margin: 0.25rem 0.375rem 0.25rem 0.125rem; }
  }
  @media (forced-colors: active) { .pill:not(.tall) form { border: 1px solid; } }

  /* The text on top and a row of buttons below it, as in the box of the start page */
  .tall { display: flex; flex-wrap: wrap; align-items: center; padding: 0.45rem; border: 1px solid var(--prompt-edge); border-radius: var(--prompt-round); background: var(--prompt); box-shadow: var(--prompt-shadow); transition: border-color 0.15s; }
  .tall:focus-within { border-color: var(--prompt-focus); }
  .tall form { display: contents; }
  .tall form > :global(.prompt-field) { order: 1; flex: 1 0 100%; padding-inline: 0.5rem; }
  .tall form > :global(.prompt-field)::before { right: 0.5rem; left: 0.5rem; }
  .tall form > :global(button.icon) { order: 4; flex: none; margin-block: 0; }
  .tall form > :global(button.attach) { order: 2; width: 2.5rem; min-height: 2.5rem; margin: 0; background: var(--prompt-knob); }
  .tall form > :global(button.attach:hover) { background: color-mix(in oklab, var(--text) 12%, var(--prompt-knob)); }
  .tall > :global(.controls) { order: 3; margin-left: 0.25rem; }
  .quick { display: flex; flex-wrap: wrap; gap: 0.45rem; }
  .quick button { border-radius: 999px; }
  @media (max-width: 50rem) {
    .quick { flex-wrap: nowrap; overflow-x: auto; scrollbar-width: none; }
    .quick button { flex: none; }
  }
  .refused { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 0.5rem 0.75rem; }
  .refused p { flex: 1 1 14rem; min-width: 0; margin: 0; }
  .refused q { display: block; overflow: hidden; color: var(--quiet); text-overflow: ellipsis; white-space: nowrap; }
  .refused button { flex: none; }
  .draft { display: flex; align-items: center; gap: 0.5rem; color: var(--quiet); font-size: 0.92rem; }
  .draft span { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .draft button { color: var(--link); white-space: nowrap; }
</style>
