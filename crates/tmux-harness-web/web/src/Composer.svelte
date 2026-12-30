<script lang="ts">
  import { ArrowUp, Eraser, Mic, Pencil, Settings, Square } from '@lucide/svelte'
  import { onMount, tick, untrack } from 'svelte'
  import Attachments from './Attachments.svelte'
  import { pastedImages } from './lib/paste'
  import Controls from './Controls.svelte'
  import VoiceBar from './VoiceBar.svelte'
  import PromptBox from './PromptBox.svelte'
  import Completions from './Completions.svelte'
  import { complete, edit as insertion, type Choice } from './lib/completion'
  import { Completer } from './lib/completions.svelte'
  import type { Conversation } from './lib/conversation.svelte'
  import { canDictate, Dictation } from './lib/dictation.svelte'
  import Field from './Field.svelte'
  import { callOff, firstOf, taken as firstTaken } from './lib/first.svelte'
  import { app, composer } from './lib/menus'
  import { hold } from './lib/hold'
  import { native } from './lib/native.svelte'
  import { prefs } from './lib/prefs.svelte'
  import { withQuote } from './lib/quote'
  import { sessions } from './lib/sessions.svelte'
  import { fit, type Gap, gapAt, namesOf, typed } from './lib/speech'
  import type { QuickOption, Session } from './lib/types'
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

  const voice = new Dictation()
  /** Where what is said goes, and the text as it was when it began. */
  let gap = $state.raw<Gap & { was: string }>({ before: '', after: '', was: '' })
  /** What there would be if it ended now. */
  let written = $derived(voice.on ? gap.before + fit(gap, voice.words) + gap.after : text)
  $effect(() => {
    if (written) localStorage.setItem(key, written)
    else localStorage.removeItem(key)
  })
  // With a keyboard Enter sends; on a touch screen it is the only way to a new line
  const enterSends = matchMedia('(pointer: fine)').matches

  const tray = untrack(() => trayOf(talk.id))
  const completer = untrack(() => new Completer(talk.id, () => session.agent))
  const listId = `completions-${Math.random().toString(36).slice(2)}`
  let field: Field
  let focused = $state(false)
  $effect(() => {
    if (!focused) return
    native.takes(talk.id)
    return () => native.takes('')
  })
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
    if (voice.on) return text === gap.was ? undefined : typeOver()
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
    if (voice.on && speaking(event)) return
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
  /** The microphone is held; `away`: but not any more, as the finger left it. */
  let held = $state(false)
  let away = $state(false)
  let sending = false
  /** Names that may be said here, the nearest first. */
  function names() {
    const paths = talk.items.slice(-60).reverse().flatMap((item) => (item.kind === 'diff' ? [item.path.split('/').pop()] : item.kind === 'tool_call' ? [item.name] : []))
    return namesOf([session.cwd.split('/').pop(), session.windowName, sessions.on(session.host)?.label, session.label, session.agent, ...(session.title ?? '').split(/\s+/).filter((w) => /[-_.\d]|\p{Ll}\p{Lu}/u.test(w)), ...paths])
  }
  /** What the phone itself could not do, while its problem shows. */
  let elsewhere = $state('')
  function dictate(anywhere = false) {
    problem = elsewhere = ''
    sending = false
    completer.close()
    gap = { ...gapAt(text, field.focused() ? field.caret() : [text.length, text.length]), was: text }
    voice.start(names(), (words, trouble) => {
      problem = trouble?.says ?? ''
      elsewhere = trouble?.other ? trouble.says : ''
      put(words)
      const now = sending && !trouble
      held = away = sending = false
      if (now && ready) void send()
    }, anywhere)
  }
  /** What was said becomes text like any other. */
  function put(words: string, more = '') {
    const said = fit(gap, words)
    if (!said && !more) return
    const start = gap.before + said + more
    text = start + gap.after
    // Not where it is without the focus: that would bring up a phone's keyboard
    if (field.focused()) void tick().then(() => field.select(start.length))
  }
  /** Whoever types while it listens goes on behind the last word. */
  function typeOver() {
    const words = voice.words
    const more = typed(gap.was, text)
    voice.drop()
    held = away = false
    put(words, more)
  }
  function finish(then?: 'send' | 'edit') {
    sending = then === 'send'
    voice.finish()
    if (then === 'edit') field.focus({ preventScroll: true })
  }
  /** The two parts of what was said, with the spaces around both. */
  function shown() {
    const all = fit(gap, voice.words)
    const start = all.length - all.trimStart().length
    const kept = voice.kept ? start + voice.kept.length + (voice.running ? 1 : 0) : start
    return { kept: all.slice(0, kept), running: all.slice(kept) }
  }
  function cancel() {
    voice.drop()
    held = away = false
  }
  /** Its keys; true: it was one of them. */
  function speaking(event: KeyboardEvent) {
    const sends = event.key === 'Enter' && !event.isComposing && !event.shiftKey && (enterSends || event.ctrlKey || event.metaKey)
    if (event.key !== 'Escape' && !sends) return false
    event.preventDefault()
    event.stopPropagation()
    if (event.key === 'Escape') cancel()
    else finish('send')
    return true
  }
  const microphone = hold({
    down: () => { if (!voice.on) { dictate(); held = true } },
    move: (now) => { away = held && now },
    up: (tapped, gone) => {
      if (!held) return
      held = away = false
      if (gone) cancel()
      else if (!tapped) finish(prefs.voiceSends ? 'send' : undefined)
    },
  })
  $effect(() => { if (blocked && voice.on) untrack(() => finish()) })
  function edit() {
    taken = text = talk.terminalDraft
  }
</script>

{#if talk.terminalDraft && !text && taken === undefined}
  <div class="draft">
    <span>Draft in the terminal: {talk.terminalDraft}</span>
    <button class="plain" onclick={edit}><Pencil />Edit here</button>
  </div>
{/if}
{#if first?.waiting}
  <div class="draft" role="status">
    <span>{first.note ? 'Canceling' : `Sends when ${session.label ?? 'the agent'} is ready`}: {first.text}</span>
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
    {#if hindered?.note === problem}<button disabled={!ready} title="Replace the draft in the terminal and send" onclick={() => void send(text, hindered?.now, true)}><Eraser />Replace draft and send</button>{/if}
    {#if problem && elsewhere === problem}
      <button onclick={() => app.start('settings', undefined, undefined, 'voice')}><Settings />Voice settings</button>
      <button title="Audio may be sent to Google" onclick={() => dictate(true)}><Mic />Use online recognition</button>
    {/if}
  </div>
{/if}
<!-- A press on a button leaves the focus, and with it a phone's keyboard, where it is -->
<PromptBox {session} listening={voice.on} {held} onsubmit={() => void send()} onmousedown={(event) => { if (!field.contains(event.target) && field.focused()) event.preventDefault() }}>
  <Completions {completer} id={listId} onchoose={choose_completion} />
  <Attachments bind:this={attachments} {tray} />
  <Field bind:this={field} bind:value={text} heard={voice.on ? { before: gap.before, ...shown(), after: gap.after } : undefined} onheard={() => { if (!held) finish('edit') }} {onkeydown} {onpaste} onlook={look} onfocus={() => (focused = true)} onblur={() => { focused = false; completer.close() }}
    role="combobox" aria-autocomplete="list" aria-expanded={completer.open} aria-controls={completer.open ? listId : undefined}
    aria-activedescendant={completer.open ? `${listId}-${completer.active}` : undefined}
    aria-label="Prompt" placeholder={voice.on ? (voice.ready ? 'Listening…' : 'Starting…') : blocked ? 'Answer the question first' : `Message ${session.label ?? session.agent}…`} />
  {#if canDictate() && !armed && !stopping}
    <button type="button" class={['icon', 'mic', { hearing: voice.on }]} aria-label="Voice typing" title="Voice typing. Hold to talk" disabled={blocked} {@attach microphone}><Mic /></button>
  {/if}
  {#if voice.on}<VoiceBar {voice} {held} {away} sends={prefs.voiceSends} oncancel={cancel} ondone={() => finish()} onsend={first || blocked || tray.failed ? undefined : () => finish('send')} />{/if}
  {#if working && !filled}
    <button type="button" class={['icon', 'stop', { armed, stopping }]} aria-label={stopping ? 'Stopping' : armed ? 'Press again to stop' : 'Stop'} title={armed ? 'Press again to stop' : 'Stop agent'} disabled={stopping} onclick={press}><Square fill="currentColor" />{#if stopping}Stopping{:else if armed}Stop{/if}</button>
  {:else}
    <button class="icon send" aria-label={working ? 'Queue' : 'Send'} title={tray.failed ? 'Remove or retry the failed upload first' : working ? 'Send after this turn (Alt M: now)' : 'Send'} disabled={!ready}><ArrowUp /></button>
  {/if}
  {#snippet row()}<Controls {session} {phase} inside />{/snippet}
</PromptBox>

<style>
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
  /* As wide as the box, not as its line */
  .draft { display: flex; min-width: 0; max-width: 100%; align-items: center; gap: 0.5rem; color: var(--quiet); font-size: 0.92rem; }
  .draft span { flex: 0 1 auto; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .draft button { color: var(--link); white-space: nowrap; }
</style>
