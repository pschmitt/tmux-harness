<script lang="ts">
  import { ArrowDown, ArrowDownToLine, ChevronLeft, ChevronRight, CloudOff, Folder, Layers, Server, SquareTerminal, Timer, X } from '@lucide/svelte'
  import { onMount, tick, untrack } from 'svelte'
  import { cubicOut } from 'svelte/easing'
  import AgentMark from './AgentMark.svelte'
  import StateIcon from './StateIcon.svelte'
  import Composer from './Composer.svelte'
  import Controls from './Controls.svelte'
  import DialogCard from './DialogCard.svelte'
  import DropTarget from './DropTarget.svelte'
  import FindBar from './FindBar.svelte'
  import ImageViewer, { setViewer } from './ImageViewer.svelte'
  import Message from './Message.svelte'
  import NextAsking from './NextAsking.svelte'
  import PanelChips from './PanelChips.svelte'
  import PanelDrawer from './PanelDrawer.svelte'
  import ViewSwitch from './ViewSwitch.svelte'
  import Work from './Work.svelte'
  import { reason } from './lib/api'
  import { dataUrl, words } from './lib/attachment'
  import { LOST, type Kept } from './lib/deliver'
  import { closing } from './lib/closing.svelte'
  import { finding } from './lib/finding.svelte'
  import { hostOf, windowPlace } from './lib/hosts'
  import { context } from './lib/menu.svelte'
  import { composer, conversationMenu } from './lib/menus'
  import { outbox } from './lib/outbox.svelte'
  import { Conversation } from './lib/conversation.svelte'
  import { manage } from './lib/manage.svelte'
  import { PanelDock } from './lib/panels.svelte'
  import { motion } from './lib/prefs.svelte'
  import { sessions } from './lib/sessions.svelte'
  import { swipe } from './lib/swipe'
  import { ACTIVITY, recent, running, setTasks, taskOf } from './lib/tasks'
  import { blocks, lasting, shortPath } from './lib/timeline'
  import { toast } from './lib/toasts.svelte'
  import { tray } from './lib/uploads.svelte'
  import type { ImageRef, Session } from './lib/types'

  let { id, turn, onreplaced, neighbour, onstep }: {
    id: string
    /** It came by a swipe to the next (1) or the one before (-1). */
    turn: number
    onreplaced: (now: string) => void
    /** The conversation before (-1) or after (1) this one in the list. */
    neighbour: (by: number) => Session | undefined
    onstep: (by: number) => void
  } = $props()

  const arrived = untrack(() => turn)
  /** A finger that goes to the side, and which way it would leave. */
  let slide = $state.raw<{ dx: number; by: number; to?: Session }>()
  const sliding = swipe({
    move: (dx, by) => (slide = { dx, by, to: neighbour(dx < 0 ? 1 : -1) }),
    end: (by) => {
      const go = by && slide?.to
      slide = undefined
      if (go) onstep(by)
    },
  })

  // The parent makes a new view for each id
  const talk = untrack(() => new Conversation(id, (now) => onreplaced(now)))
  onMount(() => {
    // The dialog card and the keyboard of a phone take room from the messages
    const resized = new ResizeObserver(() => { if (atEnd) toEnd() })
    resized.observe(scroller)
    return () => {
      resized.disconnect()
      talk.close()
    }
  })

  const panels = new PanelDock()
  setTasks({ of: (item) => taskOf(item, session), open: (task) => panels.show(task) })
  let viewed = $state.raw<ImageRef>()
  /** The images of a prompt on its way, which the conversation does not have yet. */
  let going = $state.raw<ImageRef[]>()
  setViewer((image) => { going = undefined; viewed = image })
  async function viewSent(files: Kept[], file: Kept) {
    const all = files.filter((f) => f.thumb)
    try {
      const urls = await Promise.all(all.map((f) => dataUrl(new Blob([f.data], { type: f.type }))))
      going = urls.map((url, n) => ({ id: `${n}`, url, alt: all[n]!.name }))
      viewed = going[all.indexOf(file)]
    } catch (error) {
      toast(reason(error))
    }
  }
  let own = $derived([...new Map(talk.items.flatMap((i) => ('images' in i ? (i.images ?? []) : [])).map((i) => [i.url, i])).values()])

  // One from a subagent stands for itself
  let images = $derived(going ?? (viewed && !own.some((i) => i.url === viewed!.url) ? [viewed] : own))

  let session = $derived(sessions.find(id))
  let beside = $derived(running(session))
  $effect(() => { if (session) talk.listed() })
  // While an agent starts it may be listed by another id than the one it then gets, in the same pane
  let pane = ''
  let left = 0
  $effect(() => {
    if (session) {
      pane = session.paneId
      left = 0
      return
    }
    left ||= Date.now()
    const now = pane && Date.now() - left < 5000 ? sessions.all.find((s) => s.paneId === pane) : undefined
    if (now) untrack(() => onreplaced(now.id))
  })
  let phase = $derived(talk.pane?.state ?? session?.state)
  let dialog = $derived(talk.pane ? talk.pane.dialog : session?.dialog)
  let list = $derived(blocks(talk.items))
  let host = $derived(sessions.on(hostOf(id)))
  let ended = $derived(host?.link === 'live' && !session)

  let scroller = $state() as HTMLElement
  let foot = $state<HTMLElement>()
  const fine = matchMedia('(pointer: fine)').matches
  let atEnd = $state.raw(true)

  /** An answer is on its way; the session still says it waits for one. */
  let answered = $state.raw(false)

  function toEnd() {
    atEnd = true
    scroller?.scrollTo({ top: scroller.scrollHeight })
  }
  let top = 0
  /** Only going up leaves the end: an image that grew below may be noticed here first. */
  function scrolled() {
    // A scroll can still be on its way when the view is gone
    if (!scroller) return
    const up = scroller.scrollTop < top
    top = scroller.scrollTop
    if (up || !atEnd) measure()
  }
  function measure() {
    atEnd = scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight < 80
  }
  $effect(() => {
    void [talk.items, talk.outgoing.length, dialog, talk.pane, phase]
    if (untrack(() => atEnd)) void tick().then(toEnd)
  })

  let now = $state(Date.now() / 1000)
  $effect(() => {
    if (phase !== 'working') return
    const timer = setInterval(() => (now = Date.now() / 1000), 1000)
    return () => clearInterval(timer)
  })
  let since = $derived(phase === 'working' && session?.state === 'working' ? session.since : undefined)

  /** What comes in while one watches rises in; a page of old messages is just there. */
  let settled = false
  $effect(() => {
    if (talk.loading) return
    const timer = setTimeout(() => (settled = true), 300)
    return () => clearTimeout(timer)
  })
  const rise = (_: Element) => ({
    duration: settled && atEnd && !talk.loadingOlder ? motion(380) : 0,
    easing: cubicOut,
    css: (t: number, u: number) => `opacity: ${t}; transform: translateY(${u * 18}px)`,
  })

  /** Whether that block ends a turn: a prompt follows, or nothing any more. */
  function closes(n: number) {
    const next = list.slice(n + 1).find((b) => b.type !== 'notes')
    return next ? next.type === 'item' && next.item.kind === 'user' : phase !== 'working'
  }

  let prompts = $derived(list.flatMap((b) => (b.type === 'item' && b.item.kind === 'user' ? [{ id: b.id, text: words(b.item.text, b.item.images?.length) }] : [])).slice(-40))
  function jump(to: string) {
    scroller.querySelector(`[data-block="${CSS.escape(to)}"]`)?.scrollIntoView({ block: 'start', behavior: motion(1) ? 'smooth' : 'auto' })
  }
  /** Of the ticks, the one that Tab reaches; the arrows walk the rest. */
  let ticked = $state('')
  let stop = $derived(prompts.some((p) => p.id === ticked) ? ticked : prompts.at(-1)?.id)
  function walk(event: KeyboardEvent & { currentTarget: HTMLElement }) {
    const ticks = [...event.currentTarget.parentElement!.querySelectorAll('button')]
    const at = ticks.indexOf(event.currentTarget as HTMLButtonElement)
    const to = { ArrowUp: at - 1, ArrowDown: at + 1, Home: 0, End: ticks.length - 1 }[event.key]
    if (to === undefined || event.altKey || event.ctrlKey || event.metaKey) return
    event.preventDefault()
    ticks[to]?.focus()
  }

  async function older(limit?: number) {
    const before = scroller.scrollHeight - scroller.scrollTop
    try {
      await talk.loadOlder(limit)
      await tick()
      // The view may be gone by now
      if (scroller) scroller.scrollTop = scroller.scrollHeight - before
      return true
    } catch (error) {
      toast(reason(error))
      return false
    }
  }

  /** The find bar, once asked for, and what it begins with. */
  let find = $state.raw<{ text: string }>()
  let bar = $state<FindBar>()
  $effect(() => {
    const asked = finding.asked
    if (asked?.id !== id) return
    untrack(() => {
      finding.asked = undefined
      if (find && asked.text) bar?.look(asked.text)
      else if (find) bar?.focus()
      else find = { text: asked.text }
    })
  })
  function onkeydown(event: KeyboardEvent) {
    if (!(event.ctrlKey || event.metaKey) || event.altKey || event.shiftKey || event.key.toLowerCase() !== 'f') return
    // The second time, from our field, it is the browser's
    if (document.querySelector('dialog[open]') || (event.target as Element).closest?.('.findbar')) return
    event.preventDefault()
    finding.asked = { id, text: '' }
  }
  function endFind() {
    find = undefined
    if (fine) foot?.querySelector<HTMLElement>('.prompt-field')?.focus({ preventScroll: true })
  }

  async function respond(action: string, more?: object) {
    answered = true
    setTimeout(() => (answered = false), 4000)
    try {
      await talk.respond(action, more)
      return true
    } catch (error) {
      toast(reason(error))
      return false
    }
  }
  /** One that is not sent yet goes back into the prompt. */
  async function takeBack(entry: string) {
    const back = composer.put && (await outbox.take(entry))
    if (!back) return
    if (back.text) composer.put!(back.text)
    tray(id).putBack(back.files)
  }
  /** The running command goes on in the background, and the agent with something else. */
  let leaving = $state(false)
  async function background() {
    leaving = true
    try {
      await talk.respond('background')
    } catch (error) {
      toast(`Not in the background: ${reason(error)}`)
    }
    leaving = false
  }
  /** From the card back to the prompt, for what one says next. */
  function answer(action: string, more?: object) {
    if (fine) foot?.querySelector<HTMLElement>('.prompt-field')?.focus({ preventScroll: true })
    return respond(action, more)
  }
</script>

<svelte:window {onkeydown} />

{#if viewed}<ImageViewer {images} first={viewed.url} onclose={() => (viewed = undefined)} />{/if}

<article>
  {#if session}<DropTarget tray={tray(id)} />{/if}
  <header class={phase} {@attach context(() => session && conversationMenu(session, { phase }))}>
    <a class="back" href="#/" aria-label="All conversations"><ChevronLeft /></a>
    {#if session}<AgentMark agent={session.agent} color={session.color} />{/if}
    <div class="about">
      <div class="name">
        <h2>{#if session}<button class="title" title="Manage this conversation" onclick={() => manage(session!)}>{session.title || session.windowName}</button>{:else}Conversation{/if}</h2>
        {#if phase}<span class="state"><StateIcon state={phase} />{talk.pane?.compacting ? 'Compacting' : ''}</span>{/if}
      </div>
      <p>
        {#if sessions.several}<span class="host"><Server /><i>{host?.label}</i></span>{/if}
        {#if session}
          <button class="window" title="{session.windowName}. Manage this conversation" onclick={() => manage(session!)}><SquareTerminal /><i>{windowPlace(session.tmuxSessionName || session.tmuxSession, session.windowIndex)}</i></button>
          <span><Folder /><i>{shortPath(session.cwd)}</i></span>
        {:else if ended}<span>No longer in tmux</span>{:else if host?.problem}<span>{host.problem}</span>{/if}
      </p>
    </div>
    {#if session?.tasks?.length}
      <button
        class={['plain', 'tasks', { live: beside, old: !beside && !recent(session.tasks, Date.now()) }]} data-panel={ACTIVITY} aria-expanded={panels.open === ACTIVITY}
        aria-label={beside ? `Background tasks: ${beside} running` : 'Background tasks'} title={beside ? `${beside} running in the background` : 'What ran in the background'}
        onclick={() => (panels.open === ACTIVITY ? panels.dismiss() : panels.show())}
      ><Layers />{#if beside}<b>{beside}</b>{/if}</button>
    {/if}
    {#if session}<ViewSwitch {session} view="chat" />{/if}
    {#if session}<button class="plain close" title="Close this conversation" onclick={() => (closing.asked = { id, phase })}><X /><span>Close</span></button>{/if}
  </header>

  {#if find}<FindBar bind:this={bar} {talk} {scroller} text={find.text} onolder={() => older(300)} onshow={() => (atEnd = false)} onclose={endFind} />{/if}

  {#if slide?.to}
    <div class={['peek', { left: slide.dx > 0, ready: slide.by }]} aria-hidden="true"><StateIcon state={slide.to.state} /><span>{slide.to.title || slide.to.windowName}</span></div>
  {/if}
  <div class={['scroll', { slide, next: arrived > 0, before: arrived < 0 }]} style:translate={slide ? `${slide.to ? slide.dx * 0.6 : slide.dx * 0.12}px` : undefined} {@attach sliding} bind:this={scroller} onscroll={scrolled} ontogglecapture={measure} onloadcapture={() => { if (atEnd) toEnd() }}>
    <div class="column">
      {#if talk.older !== undefined}
        <button class="plain older" disabled={talk.loadingOlder} onclick={() => older()}>{talk.loadingOlder ? 'Loading' : 'Show earlier messages'}</button>
      {/if}
      {#each list as block, n (block.id)}
        <div class={['block', block.type]} data-block={block.id} data-items={block.type === 'item' ? block.id : block.items.map((i) => i.id).join(' ')} in:rise>
          {#if block.type === 'work'}
            <Work items={block.items} conversation={id} />
          {:else if block.type === 'notes'}
            {#if block.items.length < 3}
              {#each block.items as item (item.id)}<Message {item} {session} />{/each}
            {:else}
              <details>
                <summary><ChevronRight /><b>{block.items.length} notices</b><span>{block.items.at(-1)!.text}</span></summary>
                <div>{#each block.items as item (item.id)}<Message {item} {session} />{/each}</div>
              </details>
            {/if}
          {:else}
            <Message item={block.item} closing={closes(n)} {session} />
          {/if}
        </div>
      {:else}
        {#if !talk.problem}<p class="quiet">{talk.loading ? 'Loading the conversation.' : 'Nothing said yet. Write the first prompt below.'}</p>{/if}
      {/each}
      {#each talk.pending as { key, text, out } (key)}
        {const queued = $derived(!out || out.state === 'queued')}
        <div class="outgoing" in:rise>
          <div class="bubble">
          {#if out?.files?.length}
            <div class="sent-files">
              {#each out.files as file, n (n)}
                {#if file.thumb}<button class="plain" aria-label="Open {file.name}" onclick={() => void viewSent(out.files!, file)}><img src={file.thumb} alt="" /></button>{:else}<span>{file.name}</span>{/if}
              {/each}
            </div>
          {/if}
          {#if text || !out}<p>{text || 'An image'}</p>{/if}
          </div>
          <div class="fate">
          <small class={{ queued, problem: out?.state === 'unsure' || out?.state === 'failed' }} title={queued ? 'The agent gets to it when its turn ends' : undefined}>
            {#if queued}<Timer />Queued
            {:else if out?.state === 'sending'}Sending
            {:else if out?.state === 'waiting'}<CloudOff />{host?.link === 'live' && session?.dialog ? 'Goes out once the question is answered' : host?.link === 'live' && out.note && out.note !== LOST ? `Trying again. ${out.note}` : 'Goes out once there is a connection'}
            {:else if out?.state === 'unsure'}It may have arrived. {out.note}
            {:else if out?.state === 'failed'}Not sent. {out.note}
            {:else}Sent{/if}
          </small>
          {#if out?.state === 'unsure' || out?.state === 'failed'}<button class="plain" onclick={() => void outbox.again(out.id)}>Send again</button>{/if}
          {#if out?.state === 'unsure'}<button class="plain" onclick={() => void outbox.take(out.id)}>Dismiss</button>{/if}
          {#if out?.state === 'waiting' || out?.state === 'failed'}<button class="plain" onclick={() => void takeBack(out.id)}>Edit</button>{/if}
          </div>
        </div>
      {/each}
      {#if phase === 'working' && !talk.loading}
        <div class="busy">
          <svg viewBox="0 0 44 24" aria-hidden="true"><path d="M2 4C22 4 22 12 42 12" /><path d="M2 12H42" /><path d="M2 20C22 20 22 12 42 12" /></svg>
          <span>{talk.pane?.compacting ? 'Compacting' : 'Working'}{since ? ` for ${lasting(now - since)}` : ''}</span>
          {#if talk.pane?.queued}<span class="held">· {talk.pane.queued} queued</span>{/if}
          {#if talk.pane?.canBackground}<button class="plain icon" aria-label="Send to background" title="Send the running command to the background (Ctrl B)" disabled={leaving} onclick={background}><ArrowDownToLine /></button>{/if}
        </div>
      {/if}
      {#if talk.pane?.paneError}<p class="problem">{talk.pane.paneError}</p>{/if}
      {#if talk.problem}<p class={talk.asOf ? 'quiet' : 'problem'} role="alert">{talk.problem}</p>{/if}
    </div>
  </div>
  {#if prompts.length > 2}
    <div class="rail">
      {#each prompts as prompt (prompt.id)}
        <button class="plain" aria-label="Jump to: {prompt.text.slice(0, 80)}" tabindex={prompt.id === stop ? 0 : -1} onfocus={() => (ticked = prompt.id)} onkeydown={walk} onclick={() => jump(prompt.id)}><span>{prompt.text.slice(0, 120)}</span></button>
      {/each}
    </div>
  {/if}

  <PanelDrawer dock={panels} {session} />

  {#if session}
    <footer bind:this={foot} class={{ asking: dialog, menu: !dialog && talk.pane?.modal }}>
      {#if !atEnd}<button class="latest icon" aria-label="Go to latest" title="Go to latest" onclick={toEnd}><ArrowDown /></button>{/if}
      {#if dialog}
        {#key dialog.id ?? dialog.question}
          <DialogCard {dialog} onrespond={answer} />
        {/key}
      {:else if talk.pane?.modal}
        <div class="modal">
          <span>A menu is open in the terminal: {talk.pane.modal}</span>
          <button onclick={() => respond('escape')}>Close the menu</button>
        </div>
      {/if}
      <div class="compose">
        <Composer {talk} {session} working={phase === 'working'} blocked={!!dialog || !!talk.pane?.modal} {answered} onrespond={respond} onsend={toEnd}>
          <PanelChips dock={panels} {session} />
          {#if beside}
            <button class="plain behind" aria-label="{beside} running in the background" title="Show what runs in the background" onclick={() => panels.show()}><span class="label">{beside} in background</span><span class="count"><Layers /><b>{beside}</b></span></button>
          {/if}
        </Composer>
      </div>
      <div class="under"><Controls {session} {phase} /><NextAsking current={id} /></div>
    </footer>
  {/if}
</article>

<style>
  article { position: relative; display: flex; flex-direction: column; height: 100%; }
  header { display: flex; align-items: center; gap: 0.75rem; padding: 0.45rem 0.9rem 0.45rem 1.25rem; border-bottom: 1px solid var(--edge); }
  header :global(.mark) { width: 2rem; height: 2rem; border-radius: 11px; }
  .back { display: none; color: inherit; font-size: 1.4rem; }
  .about { flex: 1; min-width: 0; }
  .name { display: flex; align-items: center; gap: 0.4rem; }
  h2 { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-size: 1.05rem; line-height: 1.3; }
  .about p { display: flex; gap: 0.9rem; overflow: hidden; color: var(--quiet); font-size: 0.85rem; line-height: 1.3; white-space: nowrap; }
  /* The folder gives way first, then the window; the host is short and stays */
  .about p > * { display: inline-flex; flex-shrink: 9; align-items: center; gap: 0.35rem; min-width: 0; }
  .about .host { flex-shrink: 0; max-width: 40%; }
  .about i { overflow: hidden; text-overflow: ellipsis; font-style: normal; }
  .title { display: block; max-width: 100%; min-height: 0; padding: 0; overflow: hidden; border: 0; border-radius: 6px; background: none; text-align: left; text-overflow: ellipsis; white-space: nowrap; }
  .title:hover { color: var(--link); }
  .window { min-height: 0; padding: 0; border: 0; border-radius: 6px; background: none; font-family: var(--mono); }
  .about .window { flex-shrink: 1; }
  .window:hover { color: var(--link); }
  .state { display: inline-flex; flex: none; align-items: center; gap: 0.4rem; color: var(--state); font-size: 0.85rem; font-weight: 650; white-space: nowrap; }
  .state :global(svg) { width: 1.15rem; height: 1.15rem; }
  .close { min-height: 2.25rem; }
  .tasks { flex: none; gap: 0.3rem; min-width: 2.25rem; min-height: 2.25rem; padding: 0 0.5rem; color: var(--quiet); font-variant-numeric: tabular-nums; }
  .tasks.live { color: var(--working); }
  .tasks[aria-expanded='true'] { background: color-mix(in oklab, var(--link) 16%, transparent); }
  .scroll { flex: 1; min-height: 0; overflow-y: auto; overflow-anchor: none; mask: linear-gradient(transparent, #000 0.9rem calc(100% - 1rem), transparent); }
  .column { display: grid; grid-template-columns: minmax(0, 1fr); gap: 0.85rem; max-width: 54rem; margin-inline: auto; padding: 0.9rem 1.25rem calc(var(--last, 1rem) + var(--under, 0rem)); line-height: 1.45; }
  .block { position: relative; display: grid; grid-template-columns: minmax(0, 1fr); gap: 0.4rem; scroll-margin-top: 1rem; }
  .block.notes { gap: 0.3rem; }
  .notes details { color: var(--quiet); font-size: 0.85rem; }
  .notes summary { position: relative; display: flex; align-items: center; justify-content: center; gap: 0.4rem; white-space: nowrap; cursor: pointer; list-style: none; }
  .notes summary::after { content: ''; position: absolute; inset: -0.4rem 0; }
  .notes summary b { flex: none; font-weight: 650; }
  .notes summary span { overflow: hidden; text-overflow: ellipsis; }
  .notes summary :global(svg) { transition: rotate 0.35s var(--spring); }
  .notes details[open] summary :global(svg) { rotate: 90deg; }
  .notes details div { display: grid; gap: 0.3rem; margin-top: 0.3rem; }
  .older { justify-self: center; color: var(--link); }
  /* Up and down is the browser's, to the side ours */
  .scroll { touch-action: pan-y pinch-zoom; transition: translate 0.25s ease-out; }
  .scroll.slide { transition: none; }
  .scroll.next { animation: arrive 0.22s ease-out; }
  .scroll.before { --from: -5rem; animation: arrive 0.22s ease-out; }
  @keyframes arrive { from { translate: var(--from, 5rem); opacity: 0; } }
  @media (prefers-reduced-motion: reduce) { .scroll { transition: none; } .scroll.next, .scroll.before { animation: none; } }
  .peek { --shift: 0.9rem; position: absolute; z-index: 1; top: 45%; right: var(--shift); display: flex; align-items: center; gap: 0.5rem; max-width: 60%; padding: 0.6rem 0.9rem; border: 1px solid var(--edge); border-radius: 999px; background: var(--raised); box-shadow: var(--shadow); font-weight: 600; opacity: 0.6; pointer-events: none; }
  .peek.left { right: auto; left: var(--shift); }
  .peek.ready { border-color: var(--link); opacity: 1; }
  .peek span { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .peek :global(svg) { flex: none; width: 1.2rem; height: 1.2rem; }
  /* As what was said, with its mark below: it only waits */
  .outgoing { display: grid; justify-items: end; justify-self: end; gap: 0.25rem; max-width: 85%; }
  .bubble { max-width: 100%; padding: 0.45rem 0.8rem; border: 1px solid var(--bubble-edge); border-radius: 20px 20px 6px 20px; background: var(--bubble); color: var(--bubble-text); }
  .sent-files { display: flex; flex-wrap: wrap; justify-content: flex-end; gap: 0.4rem; margin-block: 0.15rem 0.35rem; font-size: 0.875rem; }
  .sent-files button { min-height: 0; padding: 0; border: 0; border-radius: 10px; cursor: zoom-in; }
  .sent-files img { display: block; width: 3.5rem; height: 3.5rem; border-radius: 10px; object-fit: cover; }
  .sent-files span { padding: 0.1rem 0.6rem; border: 1px solid var(--edge); border-radius: 8px; overflow-wrap: anywhere; }
  .outgoing p { white-space: pre-wrap; overflow-wrap: anywhere; }
  .fate { display: flex; flex-wrap: wrap; align-items: center; justify-content: flex-end; }
  .fate button { min-height: 2.25rem; padding: 0 0.5rem; color: var(--link); font-size: 0.86rem; }
  .outgoing small { display: flex; align-items: center; gap: 0.3rem; margin-right: 0.35rem; color: var(--quiet); font-size: 0.8rem; }
  .outgoing small.queued { color: var(--link); }
  .outgoing small :global(svg) { width: 0.95rem; height: 0.95rem; }
  .outgoing small.problem { color: var(--failed); }

  /* Signals on the wires of the logo while the agent works */
  .busy { display: flex; align-items: center; gap: 0.75rem; color: var(--quiet); font-variant-numeric: tabular-nums; }
  .busy > span { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .busy > .held { flex: none; margin-left: -0.2rem; }
  .busy > svg { flex: none; width: 2.75rem; height: 1.5rem; fill: none; stroke-width: 2.5; stroke-linecap: round; stroke-dasharray: 10 14; }
  .busy > svg path { animation: run 0.9s linear infinite; }
  .busy > svg path:nth-child(1) { stroke: var(--blue); }
  .busy > svg path:nth-child(2) { stroke: var(--yellow); animation-duration: 1.3s; }
  .busy > svg path:nth-child(3) { stroke: var(--done); animation-duration: 1.1s; }
  /* In the prompt's tab, as in TermuxPP */
  .behind { flex: none; gap: 0.5rem; min-height: 2.75rem; padding: 0; border: 0; color: var(--quiet); font-size: 0.9rem; font-weight: 400; white-space: nowrap; }
  button.plain.behind:hover { background: none; color: var(--text); }
  :global(.chips) + .behind .label { display: none; }
  .count { display: inline-flex; align-items: center; gap: 0.5rem; height: 2.5rem; padding: 0 0.625rem 0 0.75rem; border-radius: 1.25rem; background: var(--tone); color: var(--link); }
  .count :global(svg) { width: 1.25rem; height: 1.25rem; }
  .count b { min-width: 1.25rem; padding: 0 0.375rem; border-radius: 0.625rem; background: var(--link); color: var(--on-link); font-size: 0.72rem; line-height: 1.25rem; text-align: center; }
  .busy button.icon { flex: none; width: 2.25rem; min-height: 2.25rem; margin-block: -0.5rem; padding: 0; color: var(--link); }
  @keyframes run { to { stroke-dashoffset: -24; } }

  /* One tick for each prompt; it says which when pointed at */
  .rail { position: absolute; top: 50%; right: 0.35rem; display: none; max-height: 60%; translate: 0 -50%; }
  .rail button { position: relative; justify-content: flex-end; width: 1.75rem; min-height: 0.7rem; height: 0.7rem; padding: 0 0.3rem; border: 0; }
  .rail button:hover:not(:disabled) { background: none; }
  .rail button::after { content: ''; width: 0.7rem; height: 3px; border-radius: 2px; background: var(--quiet); opacity: 0.5; transition: width 0.3s var(--spring), background 0.15s, opacity 0.15s; }
  .rail button:is(:hover, :focus-visible)::after { width: 1.3rem; background: var(--link); opacity: 1; }
  .rail span { position: absolute; right: 2.1rem; width: max-content; max-width: 22rem; padding: 0.45rem 0.8rem; overflow: hidden; border: 1px solid var(--edge); border-radius: 12px; background: var(--raised); box-shadow: var(--shadow); text-overflow: ellipsis; white-space: nowrap; font-size: 0.9rem; opacity: 0; visibility: hidden; transition: opacity 0.15s; }
  .rail button:is(:hover, :focus-visible) span { opacity: 1; visibility: visible; }
  @media (min-width: 75rem) { .rail { display: grid; align-content: center; } }

  footer { position: relative; display: grid; gap: 0.4rem; width: 100%; max-width: 54rem; max-height: 75%; margin-inline: auto; padding: 0.25rem 1.5rem 0.6rem; }
  .under { display: flex; align-items: center; gap: 0.5rem; min-width: 0; }
  .under > :global(.controls) { flex: 1; }
  .latest { position: absolute; z-index: 1; top: -3rem; right: 0.75rem; border-radius: 50%; box-shadow: var(--shadow); }
  .compose { display: contents; }
  /* As in TermuxPP the messages go on behind the prompt's round top, and beside the tab on it. Not under what
     else asks above the prompt, nor with a panel beside them */
  article:not(:has(> :global(.drawer.beside))):has(> footer:not(.asking, .menu) > .compose > :global(.pill:first-child)) { --under: 1.75rem; }
  .scroll { margin-bottom: calc(-1 * var(--under, 0rem)); }
  footer:not(.asking, .menu) > .compose > :global(.pill:first-child > .tab:has(> *)) { position: absolute; z-index: 1; right: 0; bottom: 100%; }
  /* One row, or it would hide more than the last line */
  footer:not(.asking, .menu) > .compose > :global(.pill:first-child > .tab > .chips) { flex-wrap: nowrap; overflow-x: auto; scrollbar-width: none; }
  footer:not(.asking, .menu):has(> .compose > :global(.pill:first-child > .tab > *)) > .latest { top: -5.5rem; }
  /* What the agent does is short and on the left: the tab leaves it 15rem. Other last lines get out of its way */
  article:has(> footer:not(.asking, .menu) > .compose > :global(.pill:first-child > .tab > *)):not(:has(.busy)) { --last: 3.25rem; }
  article:has(.busy) > footer:not(.asking, .menu) > .compose > :global(.pill:first-child > .tab:has(> *)) { max-width: calc(100% - 15rem); }
  article:has(> footer:not(.asking, .menu) > .compose > :global(.pill:first-child > .tab > *)) .busy { max-width: 13.5rem; }
  article:has(> footer:not(.asking, .menu) > .compose > :global(.pill:first-child > .tab > *)) .busy > .held { display: none; }
  .modal { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 0.5rem; color: var(--waiting); }
  @media (max-width: 50rem) {
    .back { display: grid; place-content: center; width: 2.5rem; height: 2.5rem; margin: 0 -0.5rem 0 -0.25rem; }
    header { gap: 0.4rem; padding: 0.3rem 0.5rem 0.3rem 0.75rem; }
    header :global(.mark) { width: 1.75rem; height: 1.75rem; border-radius: 9px; }
    h2 { font-size: 1rem; }
    .about p span:nth-child(n + 2) { display: none; }
    /* In the menu of a long press on the header */
    .close { display: none; }
    .tasks { min-width: 2.5rem; min-height: 2.5rem; padding: 0 0.3rem; }
    .tasks.old { display: none; }
    .column { gap: 0.75rem; padding-inline: 0.9rem; }
    .busy { gap: 0.5rem; }
    .busy > svg { width: 2rem; }
    footer { gap: 0.25rem; padding: 0 0.75rem 0.35rem; }
    article:has(.busy) .behind .label { display: none; }
    footer.asking { max-height: 85%; }
    /* A question has the room; what was being written comes back after it */
    footer.asking > .compose > :global(:not(.pill)), footer.asking > .compose :global(form), footer.asking > .under > :global(.controls), footer.asking > .under:not(:has(> :global(a))) { display: none; }
  }
  /* The keyboard leaves no room for it */
  @media (max-width: 50rem) and (pointer: coarse) { footer:has(:global(.prompt-field:focus)) > .under { display: none; } footer:has(:global(.prompt-field:focus)) { padding-bottom: 0.5rem; } }
</style>
