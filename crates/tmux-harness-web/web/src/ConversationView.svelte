<script lang="ts">
  import type { Attachment } from 'svelte/attachments'
  import { ArrowDown, ArrowUp, ChevronRight, CloudOff, Eraser, TextQuote, TriangleAlert, Folder, SendHorizontal, SendToBack, SquareTerminal, Timer, ChevronUp, Pencil, RotateCw, X, Zap } from '@lucide/svelte'
  import HostIcon from './HostIcon.svelte'
  import Skeleton from './Skeleton.svelte'
  import { onDestroy, onMount, tick, untrack } from 'svelte'
  import { cubicOut } from 'svelte/easing'
  import AgentMark from './AgentMark.svelte'
  import MoveBar from './MoveBar.svelte'
  import Away from './Away.svelte'
  import Composer from './Composer.svelte'
  import Controls from './Controls.svelte'
  import DialogCard from './DialogCard.svelte'
  import DropTarget from './DropTarget.svelte'
  import FindBar from './FindBar.svelte'
  import ImageViewer, { setViewer } from './ImageViewer.svelte'
  import MenuButton from './MenuButton.svelte'
  import Message from './Message.svelte'
  import QuoteButton from './QuoteButton.svelte'
  import LimitHit from './LimitHit.svelte'
  import NextAsking from './NextAsking.svelte'
  import Beside from './Beside.svelte'
  import BackgroundButton from './BackgroundButton.svelte'
  import PanelDrawer from './PanelDrawer.svelte'
  import ViewSwitch from './ViewSwitch.svelte'
  import Work from './Work.svelte'
  import { keep, keeping } from './lib/keep.svelte'
  import { reason } from './lib/api'
  import { says } from './lib/board'
  import SentFile from './SentFile.svelte'
  import { attached, dataUrl, promptText, sentence } from './lib/attachment'
  import { DRAFT, LOST, type Kept } from './lib/deliver'
  import { finding } from './lib/finding.svelte'
  import { hops } from './lib/hop.svelte'
  import { hostOf, windowPlace } from './lib/hosts'
  import { context } from './lib/menu.svelte'
  import { addToDraft } from './lib/drafts'
  import { below } from './lib/below'
  import { composer, conversationMenu } from './lib/menus'
  import { touch } from './lib/layout'
  import { near } from './lib/near.svelte'
  import { ABOVE, haveRead, opensAt } from './lib/reading'
  import { outbox } from './lib/outbox.svelte'
  import { Conversation, type Outgoing } from './lib/conversation.svelte'
  import { manage } from './lib/manage.svelte'
  import { PanelDock } from './lib/panels.svelte'
  import { motion, prefs } from './lib/prefs.svelte'
  import { sessions } from './lib/sessions.svelte'
  import { follows, quotable, reach, READY } from './lib/pull'
  import { type Side, type SideAction, stepOf } from './lib/sides'
  import { swipe } from './lib/swipe'
  import { setTasks, taskOf } from './lib/tasks'
  import { outcome, blocks, lasting, shortPath } from './lib/timeline'
  import { toast } from './lib/toasts.svelte'
  import { thumbOf, tray } from './lib/uploads.svelte'
  import type { ImageRef, Session } from './lib/types'
  import { Follow } from './lib/follow.svelte'

  let { id, turn, lifting, onreplaced, neighbour, onstep, onside }: {
    id: string
    /** On the foot: a finger pulls the conversations up from there. */
    lifting: Attachment<HTMLElement>
    /** It came by a swipe to the next (1) or the one before (-1). */
    turn: number
    onreplaced: (now: string) => void
    /** The conversation before (-1) or after (1) this one in the list. */
    neighbour: (by: number) => Session | undefined
    onstep: (by: number) => void
    /** Another thing that a swipe to the side does. */
    onside: (action: SideAction, side: Side) => void
  } = $props()

  const arrived = untrack(() => turn)
  /** The page under a finger that goes to the side, with the one next to it; then on its way there, or back. */
  let slide = $state.raw<{ dx: number; to?: Session; then?: 'go' | 'back' }>()
  let settling: ReturnType<typeof setTimeout> | undefined
  let head = $state() as HTMLElement
  const SETTLE = 240
  function settle(by: number) {
    const go = by && slide?.to
    if (!slide) return
    slide = { ...slide, then: go ? 'go' : 'back' }
    settling = setTimeout(() => {
      slide = undefined
      if (go) onstep(by)
    }, motion(SETTLE))
  }
  const sliding = swipe({
    on: (target) => {
      // On its way there nothing holds it any more
      if (slide?.then === 'go') return false
      // Without the prompt box there is nothing to quote into
      held = prefs.swipeQuote && composer.quote ? quotable(target) : undefined
      return prefs.swipeLeft !== 'off' || prefs.swipeRight !== 'off' || !!held
    },
    move: (far) => {
      clearTimeout(settling)
      const room = !held || far <= 0 ? 0 : prefs.swipeRight !== 'off' ? reach(innerWidth) : Infinity
      if (room && far < room) {
        slide = undefined
        return drag(far)
      }
      letGo()
      const dx = far - room
      const action = dx < 0 ? prefs.swipeLeft : prefs.swipeRight
      if (action === 'off') return void (slide = undefined)
      const by = stepOf(action)
      const to = by ? neighbour(by) : undefined
      if (to && slide?.to?.id !== to.id) void near.load(to.id, true)
      slide = { dx, to }
    },
    end: (by) => {
      if (!pull) {
        const side = by > 0 ? 'left' : 'right'
        const action = !by ? 'off' : side === 'left' ? prefs.swipeLeft : prefs.swipeRight
        settle(stepOf(action))
        if (action === 'latest') toEnd()
        else if (action !== 'off' && !stepOf(action)) onside(action, side)
        return
      }
      const quote = pull.ready || by
      letGo()
      if (quote) composer.quote?.(quoteOf(held!))
    },
  })

  /** The message under the finger, which a pull to the right quotes. */
  let held: ReturnType<typeof quotable>
  let pull = $state.raw<{ y: number; dx: number; ready: boolean }>()
  function drag(dx: number) {
    const { node } = held!
    const ready = dx >= READY
    if (ready && !pull?.ready) navigator.vibrate?.(10)
    node.style.transition = 'none'
    node.style.translate = `${follows(dx)}px`
    const [page, all, one] = [scroller!.parentElement!, scroller!, node].map((e) => e.getBoundingClientRect()) as [DOMRect, DOMRect, DOMRect]
    pull = { y: (Math.max(one.top, all.top) + Math.min(one.bottom, all.bottom)) / 2 - page.top, dx, ready }
  }
  function letGo() {
    if (!pull || !held) return
    const { style } = held.node
    pull = undefined
    style.transition = 'translate 0.2s cubic-bezier(0.2, 0.7, 0.2, 1)'
    style.translate = ''
    setTimeout(() => (style.transition = ''), 220)
  }
  function quoteOf({ node, whole }: NonNullable<typeof held>) {
    const item = whole && node.matches('.answer') && talk.items.find((i) => i.id === node.dataset.item)
    return item && item.kind === 'assistant' ? item.markdown : (node.querySelector<HTMLElement>('[data-text]') ?? node).innerText
  }
  let here = true
  onDestroy(() => {
    here = false
    clearTimeout(settling)
  })
  let shift = $derived.by(() => {
    if (!slide || slide.then === 'back') return '0px'
    if (slide.then === 'go') return slide.dx < 0 ? 'calc(-100% - var(--gap))' : 'calc(100% + var(--gap))'
    return `${slide.to ? slide.dx : slide.dx * 0.15}px`
  })

  // The parent makes a new view for each id
  const talk = untrack(() => new Conversation(id, (now) => onreplaced(now)))
  onMount(() => {
    return () => talk.close()
  })

  // Those a swipe would show, once this one is there
  $effect(() => {
    if (talk.loading || !touch()) return
    for (const by of [1, -1]) {
      const to = neighbour(by)
      if (to) untrack(() => void near.load(to.id))
    }
  })

  const panels = new PanelDock()
  setTasks({ of: (item) => taskOf(item, session), open: (task) => panels.show(task) })
  let viewed = $state.raw<ImageRef>()
  /** The images of a prompt on its way, which the conversation does not have yet. */
  let going = $state.raw<ImageRef[]>()
  setViewer((image) => { going = undefined; viewed = image })
  async function viewSent({ id: entry, files = [], state }: Outgoing, file: Kept) {
    const all = files.filter((f) => f.thumb)
    /** Until it goes out, it can be another one. */
    const replacing = (old: Kept) => async (now: File) => {
      const other: Kept = { name: now.name, type: now.type, data: await now.arrayBuffer(), thumb: await thumbOf(now) }
      if (!(await outbox.again(entry, files.map((f) => (f === old ? other : f))))) toast('It was sent already, as it was.')
    }
    try {
      const urls = await Promise.all(all.map((f) => dataUrl(new Blob([f.data], { type: f.type }))))
      going = urls.map((url, n) => ({ id: `${n}`, url, alt: all[n]!.name, replace: state === 'waiting' || state === 'failed' ? replacing(all[n]!) : undefined }))
      viewed = going[all.indexOf(file)]
    } catch (error) {
      toast(reason(error))
    }
  }
  let own = $derived([...new Map(talk.items.flatMap((i) => ('images' in i ? (i.images ?? []) : [])).map((i) => [i.url, i])).values()])

  // One from a subagent stands for itself
  let images = $derived(going ?? (viewed && !own.some((i) => i.url === viewed!.url) ? [viewed] : own))

  let session = $derived(sessions.find(id))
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
  /** On its way to another computer: then it is read-only, but for what the agent asks before it goes. */
  let moving = $derived(session && hops.moving(session))
  let dialog = $derived(talk.pane ? talk.pane.dialog : session?.dialog)
  let list = $derived(blocks(talk.items))
  let host = $derived(sessions.on(hostOf(id)))
  let ended = $derived(host?.link === 'live' && !session)

  let scroller = $state() as HTMLElement
  let foot = $state<HTMLElement>()
  const fine = matchMedia('(pointer: fine)').matches
  const follow = new Follow(80, {
    // Of an answer that nobody has seen the end of
    start: () => {
      const first = opensAt(id, list)
      const node = first && scroller.querySelector<HTMLElement>(`[data-block="${CSS.escape(first)}"]`)
      // Not where it is drawn: it may still be rising in
      return node ? node.offsetTop - (node.offsetParent === scroller ? 0 : scroller.offsetTop) - ABOVE : undefined
    },
    read: () => haveRead(id, list),
  })
  const { toEnd } = follow

  /** An answer is on its way; the session still says it waits for one. */
  let answered = $state.raw(false)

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
    duration: settled && follow.atEnd && !talk.loadingOlder ? motion(380) : 0,
    easing: cubicOut,
    css: (t: number, u: number) => `opacity: ${t}; transform: translateY(${u * 18}px)`,
  })

  /** Whether that block ends a turn: a prompt follows, or nothing any more. */
  function closes(n: number) {
    const next = list.slice(n + 1).find((b) => b.type !== 'notes')
    return next ? next.type === 'item' && next.item.kind === 'user' : phase !== 'working'
  }

  let prompts = $derived(list.flatMap((b) => (b.type === 'item' && b.item.kind === 'user' ? [{ id: b.id, text: promptText(b.item.text, b.item.images?.length) }] : [])).slice(-40))
  function jump(to: string) {
    follow.leaving()
    scroller.querySelector(`[data-block="${CSS.escape(to)}"]`)?.scrollIntoView({ block: 'start', behavior: motion(1) ? 'smooth' : 'auto' })
  }
  /** How many of the prompts that are loaded are above what is read, and how many there are. */
  let above = $state.raw({ n: 0, of: 0 })
  let looking = 0
  const said = () => [...scroller.querySelectorAll<HTMLElement>('.user[data-item]')]
  function lookAbove() {
    if (prefs.promptButton === 'off' || looking) return
    looking = requestAnimationFrame(() => {
      looking = 0
      if (!scroller || follow.atEnd) return
      const all = said()
      const top = scroller.getBoundingClientRect().top + 10
      const n = all.filter((one) => one.getBoundingClientRect().top < top).length
      if (n !== above.n || all.length !== above.of) above = { n, of: all.length }
    })
  }
  onDestroy(() => cancelAnimationFrame(looking))
  /** The ticks also show where there is no mouse, for a while after a press on that button. */
  let ticks = $state(false)
  let gone: ReturnType<typeof setTimeout> | undefined
  function showTicks() {
    ticks = true
    clearTimeout(gone)
    gone = setTimeout(() => (ticks = false), 4000)
  }
  onDestroy(() => clearTimeout(gone))
  function toPrompt() {
    follow.leaving()
    said()[above.n - 1]?.closest('.block')?.scrollIntoView({ block: 'start', behavior: motion(1) ? 'smooth' : 'auto' })
    showTicks()
  }
  /** A finger along the ticks goes from prompt to prompt. */
  function scrub(event: PointerEvent & { currentTarget: HTMLElement }) {
    if (!event.buttons || event.pointerType === 'mouse') return
    showTicks()
    const at = [...event.currentTarget.children].findIndex((tick) => event.clientY <= tick.getBoundingClientRect().bottom)
    const to = prompts.at(at)?.id
    if (!to || to === ticked) return
    ticked = to
    follow.leaving()
    scroller.querySelector(`[data-block="${CSS.escape(to)}"]`)?.scrollIntoView({ block: 'start' })
  }

  /** What was there when the end was last in view; what came since is counted on the button to it. */
  let seenTo = $state.raw<string>()
  $effect(() => {
    if (follow.atEnd) seenTo = list.at(-1)?.id
  })
  let unseen = $derived(follow.atEnd ? 0 : list.slice(list.findLastIndex((b) => b.id === seenTo) + 1).filter((b) => b.type === 'item').length)
  let upButton = $derived(!follow.atEnd && above.n > 0 ? prefs.promptButton : 'off')
  let downButton = $derived(follow.atEnd ? 'off' : prefs.latestButton)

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
  /** Out of the agent's queue and back into the prompt: that one, or all of them. */
  let taking = $state(false)
  async function takeQueued(one?: string) {
    // The box is not there while a question is open
    if (taking || !composer.put) return
    taking = true
    const back = await talk.takeQueued(one)
    taking = false
    if ('problem' in back) return toast(`Not taken back: ${back.problem}`)
    // Another conversation may be open by now: then its draft has it
    if (composer.put && here) {
      if (back.text) composer.put(back.text)
    } else if (back.text) addToDraft(id, back.text)
    tray(id).putBack(back.files)
    if (back.lost) toast(`${back.lost > 1 ? `${back.lost} images were` : 'An image was'} pasted in the terminal. Attach ${back.lost > 1 ? 'them' : 'it'} again.`)
  }
  /** The last one that waits, in the agent's queue or still here. */
  function takeLast() {
    const { pending, pane, lastQueued } = talk
    // What is still here comes after what the agent has
    const own = pending.findLast(({ out }) => out?.state === 'waiting' || out?.state === 'failed')?.out
    const one = pending.findLast((p) => p.take)?.take
    if (own) void takeBack(own.id)
    else if (!moving && (one || (pane?.takeBack?.scope === 'all' && lastQueued !== undefined))) void takeQueued(one)
    else return false
    return true
  }
  /** The running command goes on in the background, and the agent with something else. */
  let sending = $state(false)
  const interrupts = $derived(talk.pane?.sendNow?.scope === 'all' && talk.pane.sendNow.interrupts)
  /** A queued prompt into the running turn: that one, or all of them. */
  async function sendNow(one?: string) {
    sending = true
    const problem = await talk.sendQueued(one)
    sending = false
    if (problem) toast(`Not sent now: ${problem}`)
  }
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

<article class={{ sliding: slide, settling: slide?.then }} style:translate={slide ? shift : undefined} style:--head={slide ? `${head.offsetHeight}px` : undefined}>
  {#if slide?.to}<Beside s={slide.to} before={slide.dx > 0} dock={panels} />{/if}
  {#if session}<DropTarget tray={tray(id)} />{/if}
  <header bind:this={head} class={phase} {@attach context(() => session && conversationMenu(session, { phase }))}>
    <MenuButton current={id} />
    {#if session}<AgentMark agent={session.agent} color={session.color} state={phase} />{/if}
    <div class="about">
      <div class="name">
        <h2>{#if session}<button class="title" title="Manage this conversation" onclick={() => manage(session!)}>{session.title || session.windowName}</button>{:else}Conversation{/if}</h2>
        {#if talk.pane?.compacting}<span class="state">Compacting</span>{/if}
      </div>
      <p>
        {#if session?.quick}<button class="quick" title="A quick chat closes by itself some time after it is finished. Press to keep it" disabled={!!keeping.busy} onclick={() => void keep(session!)}><Zap />Keep</button>{/if}
        {#if sessions.several}<span class="host"><HostIcon host={hostOf(id)} /><i>{host?.label}</i></span>{/if}
        {#if session}
          <button class="window" title="{session.windowName}. Manage this conversation" onclick={() => manage(session!)}><SquareTerminal /><i>{windowPlace(session.tmuxSessionName || session.tmuxSession, session.windowIndex)}</i></button>
          <span title={session.quick ? session.cwd : undefined}><Folder /><i>{session.quick ? 'Scratch folder' : shortPath(session.cwd)}</i></span>
        {:else if ended}<span>No longer in tmux</span>{:else if host?.problem}<span>{host.problem}</span>{/if}
      </p>
    </div>
    {#if session}<BackgroundButton dock={panels} {session} />{/if}
    {#if session}<ViewSwitch {session} view="chat" />{/if}
  </header>
  {#if talk.away && talk.problem}<Away text={talk.problem} />{/if}
  {#if session}<MoveBar s={session} full />{/if}

  {#if find}<FindBar bind:this={bar} {talk} {scroller} text={find.text} onolder={() => older(300)} onshow={() => (follow.atEnd = false)} onclose={endFind} />{/if}

  {#if pull}<span class={['pull', { ready: pull.ready }]} style:top="{pull.y}px" style:opacity={Math.min(1, pull.dx / READY)} aria-hidden="true"><TextQuote /></span>{/if}
  {#if upButton === 'top'}<div class="over">{@render toPrompts()}</div>{/if}
  {#snippet toPrompts()}
    <button class="jump" title="Go to your prompt before this" onclick={toPrompt}><ArrowUp />Your prompt<small>{above.n} of {above.of}</small></button>
  {/snippet}
  <div class="scroll" onscroll={lookAbove} {@attach sliding} bind:this={scroller} {@attach follow.attach}>
    <div class={['column', { waiting: talk.loading && !list.length, came: arrived }]}>
      {#if talk.older !== undefined}
        <button class="plain older" disabled={talk.loadingOlder} onclick={() => older()}><ChevronUp />{talk.loadingOlder ? 'Loading' : 'Show earlier messages'}</button>
      {/if}
      {#each list as block, n (block.id)}
        <div class={['block', block.type]} data-block={block.id} data-items={block.type === 'item' ? block.id : block.items.map((i) => i.id).join(' ')} in:rise>
          <!-- One that cannot be drawn must not take the others with it -->
          <svelte:boundary onerror={(error) => console.error(error)}>
            {#if block.type === 'work'}
              <Work items={block.items} conversation={id} />
            {:else if block.type === 'notes'}
              {#if block.items.length < 3}
                {#each block.items as item (item.id)}<Message {item} {session} />{/each}
              {:else}
                <details>
                  <summary><ChevronRight /><b>{block.items.length} notices</b><span>{outcome(block.items.at(-1)!)?.title ?? block.items.at(-1)!.text}</span></summary>
                  <div>{#each block.items as item (item.id)}<Message {item} {session} />{/each}</div>
                </details>
              {/if}
            {:else}
              <Message item={block.item} closing={closes(n)} {session} />
            {/if}
            {#snippet failed()}<p class="problem">This message cannot be shown here. The terminal has it.</p>{/snippet}
          </svelte:boundary>
        </div>
      {:else}
        {#if !talk.problem}{#if !talk.loading}<p class="quiet">Nothing said yet. Write the first prompt below.</p>{:else if arrived && session}<p>{says(session).text}</p>{:else}<Skeleton label="Loading the conversation" />{/if}{/if}
      {/each}
      {#each talk.pending as { key, text, out, send, take }, n (key)}
        {const queued = $derived(!out || out.state === 'queued')}
        <!-- One that was not sent from here has its files in its text -->
        {const foreign = $derived(out ? undefined : attached(text))}
        <div class="outgoing" in:rise>
          <div class="bubble">
          {#if out?.files?.length}
            <div class="sent-files">
              {#each out.files as file, n (n)}
                {#if file.thumb}<button class="plain" aria-label="Open {file.name}" onclick={() => void viewSent(out, file)}><img src={file.thumb} alt="" /></button>{:else}<SentFile name={file.name} />{/if}
              {/each}
            </div>
          {:else if foreign?.files.length}
            <div class="sent-files">{#each foreign.files as name, n (n)}<SentFile {name} />{/each}</div>
          {/if}
          {#if foreign ? foreign.text || !foreign.files.length : text}<p>{(foreign ? foreign.text : text) || 'An image'}</p>{/if}
          </div>
          <div class="fate">
          <small class={{ problem: out?.state === 'unsure' || out?.state === 'failed' }} title={queued ? 'The agent gets to it when its turn ends' : undefined}>
            {#if queued}<Timer />Queued
            {:else if out?.state === 'sending'}Sending
            {:else if out?.state === 'waiting'}<CloudOff />{host?.link === 'live' && moving ? `Goes out on ${moving.to}` : host?.link === 'live' && session?.dialog ? 'Goes out once the question is answered' : host?.link === 'live' && out.note && out.note !== LOST ? `Trying again. ${out.note}` : host && sessions.link === 'live' && host.link === 'lost' ? `Goes out once ${host.label} is back` : 'Goes out once there is a connection'}
            {:else if out?.state === 'unsure'}It may have arrived. {sentence(out.note)}
            {:else if out?.state === 'failed'}Not sent. {sentence(out.note)}
            {:else}Sent{/if}
          </small>
          {#if send}<button class="plain" title="Send this one into the running turn" disabled={sending || !!moving} onclick={() => void sendNow(send)}><SendHorizontal />Send now</button>
          {:else if n === talk.lastQueued && talk.pane?.sendNow?.scope === 'all'}{@render sendAll()}{/if}
          {#if take}<button class="plain" title="Take this one back into the prompt" disabled={taking || !!moving} onclick={() => void takeQueued(take)}><Pencil />Edit</button>
          {:else if n === talk.lastQueued && talk.pane?.takeBack?.scope === 'all'}<button class="plain" title={n ? `Take all ${n + 1} back into the prompt, as one` : 'Take it back into the prompt'} disabled={taking || !!moving} onclick={() => void takeQueued()}><Pencil />{n ? 'Edit all' : 'Edit'}</button>{/if}
          {#if out?.state === 'unsure' || out?.state === 'failed'}<button class="plain" onclick={() => void outbox.again(out.id)}><RotateCw />Send again</button>{/if}
          {#if out?.code === DRAFT && out.state === 'failed'}<button class="plain" title="Erases the draft in the terminal and sends this instead" onclick={() => void outbox.again(out.id, undefined, true)}><Eraser />Erase draft and send</button>{/if}
          {#if out?.state === 'unsure'}<button class="plain" onclick={() => void outbox.take(out.id)}><X />Dismiss</button>{/if}
          {#if out?.state === 'waiting' || out?.state === 'failed'}<button class="plain" onclick={() => void takeBack(out.id)}><Pencil />Edit</button>{/if}
          </div>
        </div>
      {/each}
      {#if phase === 'working' && !talk.loading}
        <div class="busy">
          <i aria-hidden="true"><b></b><b></b><b></b></i>
          <span>{talk.pane?.compacting ? 'Compacting' : 'Working'}{since ? ` for ${lasting(now - since)}` : ''}</span>
          {#if talk.pane?.queued}<span class="held">· {talk.pane.queued} queued</span>{/if}
          {#if talk.pane?.sendNow?.scope === 'all' && talk.lastQueued === undefined}{@render sendAll()}{/if}
          {#if talk.pane?.canBackground}<button class="plain now" title="Send the running command to the background (Ctrl B)" disabled={leaving || !!moving} onclick={background}><SendToBack />Background</button>{/if}
        </div>
      {/if}
      {#snippet sendAll()}
        <button class="plain now" title="Send the queued prompts into the running turn (Alt M in an empty prompt){interrupts ? '. May interrupt the answer being written' : ''}" disabled={sending || !!moving} onclick={() => void sendNow()}><SendHorizontal />Send now</button>
      {/snippet}
      {#if talk.pane?.paneError}<p class="problem boxed" role="alert"><TriangleAlert /><span>{talk.pane.paneError}</span></p>{/if}
      {#if talk.problem && !talk.away}<p class="problem boxed" role="alert"><TriangleAlert /><span>{talk.problem}</span></p>{/if}
    </div>
  </div>
  {#if prompts.length > 2}
    <div class={['rail', { ticks }]} onpointerdown={scrub} onpointermove={scrub} role="presentation">
      {#each prompts as prompt (prompt.id)}
        <button class="plain" aria-label="Jump to: {prompt.text.slice(0, 80)}" tabindex={prompt.id === stop ? 0 : -1} onfocus={() => (ticked = prompt.id)} onkeydown={walk} onclick={() => jump(prompt.id)}><span>{prompt.text.slice(0, 120)}</span></button>
      {/each}
    </div>
  {/if}

  <PanelDrawer dock={panels} {session} />

  <QuoteButton within={scroller} {foot} />

  {#if session}
    <!-- Higher while there are buttons over it -->
    <footer bind:this={foot} {@attach lifting} {@attach below(8 + (downButton === 'off' ? 0 : 48) + (upButton === 'bottom' ? 48 : 0))} class={{ asking: dialog, menu: !dialog && talk.pane?.modal }}>
      {#if upButton === 'bottom' || downButton !== 'off'}
        <div class="jumps">
          {#if upButton === 'bottom'}{@render toPrompts()}{/if}
          {#if downButton !== 'off'}<button class={['latest icon', downButton]} aria-label={unseen ? `Go to latest, ${unseen} new` : 'Go to latest'} title="Go to latest" onclick={toEnd}><ArrowDown />{#if unseen}<small>{Math.min(unseen, 99)}</small>{/if}</button>{/if}
        </div>
      {/if}
      {#if dialog && (moving?.phase ?? 'waiting') === 'waiting'}
        {#key dialog.id ?? dialog.question}
          <DialogCard {dialog} still={!!arrived && !talk.pane} onrespond={answer} />
        {/key}
      {:else if talk.pane?.modal && !moving}
        <div class="modal">
          <span>A menu is open in the terminal: {talk.pane.modal}</span>
          <button onclick={() => respond('escape')}><X />Close the menu</button>
        </div>
      {/if}
      {#if moving}
        <p class="readonly">{moving.phase === 'waiting' ? 'No new prompts: it' : 'Read-only: it'} is being moved to {moving.to}. Your draft goes along.</p>
      {:else}
        <div class="compose">
          <Composer {talk} {session} {phase} working={phase === 'working'} blocked={!!dialog || !!talk.pane?.modal} {answered} onrespond={respond} onsend={toEnd} onback={takeLast} />
        </div>
        <div class="under">{#if prefs.promptBox === 'compact'}<Controls {session} {phase} />{:else}<LimitHit {session} />{/if}<NextAsking current={id} /></div>
      {/if}
    </footer>
  {/if}
</article>

<style>
  .readonly { margin: 0; padding: 0.85rem 1.1rem; border-radius: 18px; background: var(--well); color: var(--quiet); text-align: center; }
  article { position: relative; display: flex; flex-direction: column; height: 100%; }
  header { display: flex; align-items: center; gap: 0.75rem; padding: 0.45rem 0.9rem 0.45rem 1.25rem; border-bottom: 1px solid var(--edge); }
  header :global(.mark) { width: 2rem; height: 2rem; border-radius: 11px; }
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
  .quick { flex: none; gap: 0.3rem; min-height: 0; padding: 0 0.5rem; border: 0; border-radius: 7px; background: color-mix(in oklab, var(--link) 20%, transparent); color: var(--link); font-weight: 600; }
  .window:hover { color: var(--link); }
  .state { flex: none; color: var(--state); font-size: 0.85rem; font-weight: 650; white-space: nowrap; }
  .scroll { flex: 1; min-height: 0; overflow-y: auto; overflow-anchor: none; mask: linear-gradient(transparent, #000 0.9rem calc(100% - 1rem), transparent); }
  .column { display: grid; grid-template-columns: minmax(0, 1fr); gap: 0.85rem; max-width: 54rem; margin-inline: auto; padding: 0.9rem 1.25rem calc(var(--last, 1rem) + var(--under, 0rem)); line-height: 1.45; }
  .block { position: relative; display: grid; grid-template-columns: minmax(0, 1fr); gap: 0.4rem; scroll-margin-top: 1rem; }
  .block.notes { gap: 0.3rem; }
  .notes details { color: var(--quiet); font-size: 0.85rem; }
  .notes summary { position: relative; display: flex; align-items: center; gap: 0.4rem; white-space: nowrap; cursor: pointer; list-style: none; }
  .notes summary::after { content: ''; position: absolute; inset: -0.4rem 0; }
  .notes summary b { flex: none; font-weight: 650; }
  .notes summary span { overflow: hidden; text-overflow: ellipsis; }
  .notes summary :global(svg) { transition: rotate 0.35s var(--spring); }
  .notes details[open] summary :global(svg) { rotate: 90deg; }
  .notes details div { display: grid; gap: 0.3rem; margin-top: 0.3rem; }
  .older { justify-self: center; color: var(--link); }
  /* Up and down is the browser's, to the side ours */
  .scroll { touch-action: pan-y; }
  /* The pages lie side by side, with a gap */
  article { --gap: 0.75rem; }
  article.sliding { will-change: translate; }
  .pull { position: absolute; left: 0.6rem; z-index: 2; display: grid; place-items: center; width: 2.2rem; height: 2.2rem; margin-top: -1.1rem; border-radius: 50%; background: var(--well); color: var(--quiet); pointer-events: none; transition: background 0.12s, color 0.12s, scale 0.12s; scale: 0.85; }
  .pull.ready { background: var(--link); color: var(--page); scale: 1; }
  article.settling { transition: translate 0.24s cubic-bezier(0.2, 0.7, 0.2, 1); }
  /* What the swipe already showed stands where the end will be, until that is there */
  .column.waiting.came { align-content: end; min-height: 100%; }
  /* As what was said, with its mark below: it only waits */
  .outgoing { display: grid; justify-items: end; justify-self: end; gap: 0.25rem; max-width: 85%; }
  .bubble { max-width: 100%; padding: 0.45rem 0.8rem; border: 1px solid var(--bubble-edge); border-radius: 20px 20px 6px 20px; background: var(--bubble); color: var(--bubble-text); }
  .sent-files { display: flex; flex-wrap: wrap; justify-content: flex-end; gap: 0.4rem; margin-block: 0.15rem 0.35rem; font-size: 0.875rem; }
  .sent-files button { min-height: 0; padding: 0; border: 0; border-radius: 10px; cursor: zoom-in; }
  .sent-files img { display: block; width: 3.5rem; height: 3.5rem; border-radius: 10px; object-fit: cover; }
  .outgoing p { white-space: pre-wrap; overflow-wrap: anywhere; }
  /* What it is stands there as text; what one can do about it are buttons */
  .fate { display: flex; flex-wrap: wrap; align-items: center; justify-content: flex-end; gap: 0.4rem; }
  .busy .now, .fate button { flex: none; min-height: 1.9rem; padding: 0 0.7rem 0 0.6rem; border: 1px solid var(--edge); border-radius: 999px; background: var(--solid); font-size: 0.86rem; }
  .busy .now:hover:enabled, .fate button:hover:enabled { border-color: color-mix(in oklab, var(--link) 50%, transparent); background: color-mix(in oklab, var(--link) 14%, var(--solid)); }
  .busy .now :global(svg), .fate button :global(svg) { width: 0.95rem; height: 0.95rem; color: var(--link); }
  @media (pointer: coarse) { .busy .now, .fate button { min-height: 2.4rem; padding-inline: 0.85rem; } }
  .outgoing small { display: flex; align-items: center; gap: 0.3rem; margin-right: 0.2rem; color: var(--quiet); font-size: 0.8rem; }
  .outgoing small :global(svg) { width: 0.95rem; height: 0.95rem; }
  .outgoing small.problem { color: var(--failed); }
  .boxed { display: flex; align-items: center; gap: 0.7rem; padding: 0.65rem 0.9rem; border: 1px solid color-mix(in oklab, var(--failed) 55%, transparent); border-radius: 12px; background: color-mix(in oklab, var(--failed) 18%, var(--page)); color: var(--text); }
  .boxed :global(svg) { width: 1.3rem; height: 1.3rem; color: var(--failed); }
  .boxed span { min-width: 0; overflow-wrap: anywhere; }

  .busy { display: flex; align-items: center; gap: 0.75rem; color: var(--quiet); font-variant-numeric: tabular-nums; }
  .busy > span { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .busy > .held { flex: none; margin-left: -0.2rem; }
  .busy > i { display: flex; flex: none; gap: 0.25rem; color: var(--working); }
  .busy b { width: 0.4rem; height: 0.4rem; border-radius: 50%; background: currentColor; animation: hop 1.2s ease-in-out infinite; }
  .busy b:nth-child(2) { animation-delay: 0.15s; }
  .busy b:nth-child(3) { animation-delay: 0.3s; }
  @keyframes hop { 0%, 60%, 100% { opacity: 0.45; } 30% { translate: 0 -0.3rem; opacity: 1; } }

  /* One tick for each prompt; it says which when pointed at */
  .rail { position: absolute; top: 50%; right: 0.35rem; display: none; max-height: 60%; translate: 0 -50%; }
  .rail button { position: relative; justify-content: flex-end; width: 1.75rem; min-height: 0.7rem; height: 0.7rem; padding: 0 0.3rem; border: 0; }
  .rail button:hover:not(:disabled) { background: none; }
  .rail button::after { content: ''; width: 0.7rem; height: 3px; border-radius: 2px; background: var(--quiet); opacity: 0.5; transition: width 0.3s var(--spring), background 0.15s, opacity 0.15s; }
  .rail button:is(:hover, :focus-visible)::after { width: 1.3rem; background: var(--link); opacity: 1; }
  .rail span { position: absolute; right: 2.1rem; width: max-content; max-width: 22rem; padding: 0.45rem 0.8rem; overflow: hidden; border: 1px solid var(--edge); border-radius: 12px; background: var(--raised); box-shadow: var(--shadow); text-overflow: ellipsis; white-space: nowrap; font-size: 0.9rem; opacity: 0; visibility: hidden; transition: opacity 0.15s; }
  .rail button:is(:hover, :focus-visible) span { opacity: 1; visibility: visible; }
  @media (min-width: 75rem) { .rail { display: grid; align-content: center; } }
  .rail.ticks { display: grid; align-content: center; touch-action: none; }

  footer { position: relative; display: grid; gap: 0.4rem; width: 100%; max-width: 54rem; max-height: 75%; margin-inline: auto; padding: 0.25rem 1.5rem 0.6rem; }
  .under { display: flex; align-items: center; gap: 0.5rem; min-width: 0; }
  .under > :global(.controls) { flex: 1; }
  .under:not(:has(> *)) { display: none; }
  .jumps { position: absolute; z-index: 1; bottom: calc(100% + 0.35rem); inset-inline: 0.75rem; display: grid; justify-items: center; gap: 0.4rem; pointer-events: none; }
  .jumps > :global(*) { pointer-events: auto; }
  .latest { position: relative; border-radius: 50%; box-shadow: var(--shadow); }
  .latest.right { justify-self: end; }
  .latest.left { justify-self: start; }
  .latest small { position: absolute; top: -0.3rem; right: -0.3rem; min-width: 1.25rem; padding: 0 0.3rem; border-radius: 999px; background: var(--link); color: var(--on-link); font-size: 0.72rem; font-weight: 700; line-height: 1.25rem; text-align: center; }
  .over { position: relative; z-index: 1; height: 0; }
  .over .jump { position: absolute; top: 0.6rem; left: 50%; translate: -50% 0; }
  .jump { display: flex; align-items: center; gap: 0.45rem; width: max-content; padding: 0.45rem 0.95rem 0.45rem 0.75rem; border-radius: 999px; background: var(--raised); box-shadow: var(--shadow); font-size: 0.88rem; }
  .jump small { color: var(--quiet); }
  .compose { display: contents; }
  /* As in TermuxPP the messages go on behind the prompt's round top. Not under what
     else asks above the prompt, nor with a panel beside them */
  article:not(:has(> :global(:is(.drawer.beside, .drawer.tabs:not(.short))))):has(> footer:not(.asking, .menu) > .compose > :global(.pill:first-child)) { --under: 1.75rem; }
  .scroll { margin-bottom: calc(-1 * var(--under, 0rem)); }
  .modal { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 0.5rem; color: var(--waiting); }
  @media (max-width: 50rem) {
    header { gap: 0.4rem; padding: 0.3rem 0.5rem 0.3rem 0.75rem; }
    header :global(.mark) { width: 1.75rem; height: 1.75rem; border-radius: 9px; }
    h2 { font-size: 1rem; }
    .about p span:nth-child(n + 2) { display: none; }
    .column { gap: 0.75rem; padding-inline: 0.9rem; }
    .busy { flex-wrap: wrap; gap: 0 0.5rem; }
    footer { gap: 0.25rem; padding: 0 0.75rem 0.35rem; }
    footer:not(:has(> .under > :global(*))) { padding-bottom: 0.6rem; }
    footer.asking { max-height: 85%; }
    /* A question has the room; what was being written comes back after it */
    footer.asking > .compose > :global(.tall) { display: contents; }
    footer.asking > .compose > :global(:not(.pill)), footer.asking > .compose :global(form), footer.asking > .compose :global(.controls), footer.asking > .under > :global(.controls), footer.asking > .under:not(:has(> :global(a))) { display: none; }
  }
  /* The keyboard leaves no room for it */
  @media (max-width: 50rem) and (pointer: coarse) { footer:has(:global(.prompt-field:focus)) > .under { display: none; } footer:has(:global(.prompt-field:focus)) { padding-bottom: 0.5rem; } }
</style>
