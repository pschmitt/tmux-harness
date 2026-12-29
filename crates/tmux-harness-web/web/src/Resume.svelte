<script lang="ts">
  import { ArrowLeft, ArrowRightLeft, Folder, Search, ArrowRight, History, Play, TriangleAlert } from '@lucide/svelte'
  import CloseButton from './CloseButton.svelte'
  import { onMount, tick, untrack } from 'svelte'
  import HostIcon from './HostIcon.svelte'
  import { setViewer } from './ImageViewer.svelte'
  import { setTasks } from './lib/tasks'
  import Message from './Message.svelte'
  import MoveBar from './MoveBar.svelte'
  import ProgramIcon from './ProgramIcon.svelte'
  import Select from './Select.svelte'
  import { ApiError, call, pause, reason } from './lib/api'
  import { hops } from './lib/hop.svelte'
  import { at, daemon, split } from './lib/hosts'
  import { managing } from './lib/manage.svelte'
  import { phone, touch } from './lib/layout'
  import { complete, day, distinct, keyOf, merge, narrowed, pieces } from './lib/recorded'
  import { sessions } from './lib/sessions.svelte'
  import { ago, shortPath } from './lib/timeline'
  import type { Agent, Item, Recorded, Session } from './lib/types'

  let { host: first, said: from, onclose, onopen }: {
    /** Only that one, else all of them. */
    host?: string
    /** What a search elsewhere found, and with which words. */
    said?: { query: string; item: Recorded }
    onclose: () => void
    onopen: (id: string) => void
  } = $props()

  type Said = NonNullable<Recorded['match']>
  type Page = { items: Recorded[]; next?: number }
  /** Rounds of a search through the messages, of about 3 seconds each, before one has to ask for more. */
  const ROUNDS = 5
  const PAGE = 30
  const EVERY = '*'
  const listed = new Intl.ListFormat('en')

  // Recorded messages come without their images
  setViewer(() => {})
  setTasks({ of: () => undefined, open: () => {} })

  let box: HTMLDialogElement
  let search: HTMLInputElement
  let list: HTMLElement
  let on = $state(untrack(() => first ?? EVERY))
  let query = $state(untrack(() => from?.query ?? ''))
  let agents = $state.raw<Agent[]>([])
  let agent = $state('')
  let folder = $state('')
  let folders = $state.raw<string[]>([])
  let items = $state.raw<Recorded[]>(untrack(() => (from ? [from.item] : [])))
  /** Before when each host has more. */
  let next = $state.raw(new Map<string, number>())
  let waiting = $state(true)
  /** How many hosts are still looking. */
  let busy = $state(0)
  let loading = $derived(waiting || busy > 0)
  let problems = $state.raw(new Map<string, string>())

  /** It stays while the search it is from does: that may take a while to come to it again. */
  let kept = $derived(from && on === (first ?? EVERY) && query === from.query && !agent && !folder ? [from.item] : [])
  let picked = $state(untrack(() => (from ? keyOf(from.item) : '')))
  /** On a phone the conversation takes the place of the list. */
  let reading = $state(untrack(() => !!from))
  let shown = $derived(distinct(query.trim() ? items : complete(items, next)))
  let item = $derived(shown.find((i) => keyOf(i) === picked) ?? (phone.current ? undefined : shown[0]))
  let host = $derived(item?.host ?? '')
  let key = $derived(item && keyOf(item))
  let said = $state.raw<{ key: string; messages: Said[]; problem?: string }>()
  let tmux = $state('')
  let opening = $state(false)
  let refused = $state('')
  /** It is open outside tmux, so opening it asks again. */
  let elsewhere = $state('')

  let here = $derived(sessions.all.filter((s) => s.host === host))
  let tmuxSessions = $derived([...new Map(here.map((s) => [s.tmuxSession, s.tmuxSessionName || s.tmuxSession]))])
  let days = $derived(Map.groupBy(shown, (i) => day(i.updatedAt)))
  let hosts = $derived(sessions.hosts.filter((h) => on === EVERY ? h.link === 'live' : h.name === on).map((h) => h.name))
  let without = $derived(on === EVERY ? sessions.hosts.filter((h) => h.link !== 'live' && h.label).map((h) => h.label) : [])
  const nameOf = (id: string) => agents.find((a) => a.id === id)?.label ?? id
  /** The account's own colour, towards the text's so that it shows on any theme. */
  const inkOf = (i: Recorded) => {
    const color = agents.find((a) => a.id === i.agent)?.color
    return color && `color-mix(in oklab, ${color} 70%, var(--text))`
  }
  const kindOf = (i: Recorded) => i.kind ?? i.agent
  /** By the id its session had, as moves have it. */
  let movable = $derived(item && { id: at(host, `${kindOf(item)}:${item.id}`), host })
  let moving = $derived(movable && hops.moving(movable))
  let movedTo = $derived(movable && (hops.went(movable) ?? item!.movedTo))

  onMount(() => {
    box.showModal()
    if (touch()) box.focus()
    else search.focus()
  })

  // Hosts mostly know the same agents
  const known = new Set<string>()
  $effect(() => {
    for (const h of hosts) {
      if (known.has(h)) continue
      known.add(h)
      call<Agent[] | { agents: Agent[] }>('GET', daemon(h, 'agents')).then(
        (answer) => {
          const more = Array.isArray(answer) ? answer : answer.agents
          agents = [...agents, ...more.filter((a) => !agents.some((b) => b.id === a.id))]
        },
        // Their ids do for names
        () => known.delete(h),
      )
    }
  })
  $effect(() => {
    void host
    tmux = ''
  })
  function moved() {
    folder = picked = ''
    reading = false
  }

  let stop = new AbortController()
  let asked = new Set<string>()
  $effect(() => {
    const q = query.trim()
    void [on, agent, folder]
    const mine = new AbortController()
    stop = mine
    untrack(() => void find(q, mine.signal))
    return () => mine.abort()
  })
  // One that connects later is asked then
  $effect(() => {
    const now = hosts
    if (waiting) return
    untrack(() => { for (const h of now) if (!asked.has(h)) void ask(h, query.trim(), stop.signal) })
  })

  const page = async (h: string, signal: AbortSignal, more: Record<string, string>) => {
    const answer = await call<Page>('GET', daemon(h, `history?${new URLSearchParams({ limit: String(PAGE), ...(agent && { agent }), ...(folder && { cwd: folder }), ...more })}`), undefined, signal)
    return { ...answer, items: answer.items.map((i) => ({ ...i, host: h })) }
  }

  async function find(q: string, signal: AbortSignal) {
    waiting = true
    busy = 0
    problems = new Map()
    next = new Map()
    asked = new Set()
    // What cannot match goes at once, not when the hosts have answered
    items = merge(kept, narrowed(on === EVERY ? items : items.filter((i) => i.host === on), q, agent, folder))
    if (list && !kept.length) list.scrollTop = 0
    if (q) await pause(200, signal)
    if (!signal.aborted) waiting = false
  }
  function take(h: string, page: Page) {
    items = merge(items, page.items)
    const now = new Map(next)
    if (page.next === undefined) now.delete(h)
    else now.set(h, page.next)
    next = now
    learn(page.items)
  }
  const ask = (h: string, q: string, signal: AbortSignal) => attempt(h, signal, async () => {
    asked.add(h)
    // Titles and folders at once, then what was said
    const titles = await page(h, signal, { q })
    if (signal.aborted) return
    take(h, q ? { items: titles.items } : titles)
    if (kept.length) void tick().then(() => list?.querySelector('.row.picked')?.scrollIntoView({ block: 'nearest' }))
    if (q) await messages(h, q, signal)
  })
  async function more() {
    const { signal } = stop
    const q = query.trim()
    if (q) {
      await Promise.all([...next.keys()].map((h) => attempt(h, signal, () => messages(h, q, signal))))
      return
    }
    // Only those that hold the list up
    const enough = shown.length + PAGE
    for (let round = 0; round < ROUNDS && next.size && shown.length < enough && !problems.size && !signal.aborted; round++) {
      const edge = Math.max(...next.values())
      await Promise.all([...next].filter(([, at]) => at === edge).map(([h, at]) => attempt(h, signal, async () => {
        const older = await page(h, signal, { before: String(at) })
        if (!signal.aborted) take(h, older)
      })))
    }
  }
  async function messages(h: string, q: string, signal: AbortSignal) {
    let found = 0
    for (let round = 0; round < ROUNDS && found < PAGE; round++) {
      const before = next.get(h)
      const said = await page(h, signal, { q, messages: 'true', ...(before !== undefined && { before: String(before) }) })
      if (signal.aborted) return
      take(h, said)
      found += said.items.length
      if (said.next === undefined) return
    }
  }
  async function attempt(h: string, signal: AbortSignal, run: () => Promise<void>) {
    busy++
    if (problems.has(h)) problems = new Map([...problems].filter(([name]) => name !== h))
    try {
      await run()
    } catch (error) {
      if (!signal.aborted) problems = new Map(problems).set(h, reason(error))
    }
    if (!signal.aborted) busy--
  }
  /** The folders to choose from are those seen so far. */
  function learn(seen: Recorded[]) {
    folders = [...new Set([...folders, ...seen.map((i) => i.cwd ?? '')])].filter(Boolean).sort()
  }

  // The end of the picked conversation
  $effect(() => {
    const now = key
    const from = host
    refused = elsewhere = ''
    if (!now) return
    const { agent, id } = untrack(() => item!)
    const mine = new AbortController()
    void (async () => {
      // Not for each one that the arrow keys pass
      await pause(120, mine.signal)
      if (mine.signal.aborted) return
      try {
        const { messages } = await call<{ messages: Said[] }>('GET', daemon(from, `history/${encodeURIComponent(agent)}/${encodeURIComponent(id)}`), undefined, mine.signal)
        if (!mine.signal.aborted) said = { key: now, messages }
      } catch (error) {
        if (!mine.signal.aborted) said = { key: now, messages: [], problem: reason(error) }
      }
    })()
    return () => mine.abort()
  })
  const line = (m: Said, i: number): Extract<Item, { kind: 'user' | 'assistant' }> =>
    m.role === 'user' ? { id: String(i), kind: 'user', text: m.text } : { id: String(i), kind: 'assistant', markdown: m.text }

  function pick(i: Recorded) {
    picked = keyOf(i)
    reading = true
  }
  function keys(event: KeyboardEvent) {
    const step = { ArrowDown: 1, ArrowUp: -1 }[event.key]
    if (step) {
      event.preventDefault()
      const ordered = [...days.values()].flat()
      const to = ordered[Math.max(0, Math.min(ordered.length - 1, ordered.findIndex((i) => keyOf(i) === key) + step))]
      if (!to) return
      picked = keyOf(to)
      list.querySelectorAll('.row')[ordered.indexOf(to)]?.scrollIntoView({ block: 'nearest' })
    } else if (event.key === 'Enter' && !event.isComposing) {
      event.preventDefault()
      if (item && !item.missing) void open(item)
    }
  }
  /** Back, on a phone, is the way from the conversation to the list first. */
  function cancel(event: Event) {
    if (!phone.current || !reading) return
    event.preventDefault()
    reading = false
  }

  async function open(which: Recorded, force = false) {
    if (which.session) return onopen(at(which.host ?? '', which.session))
    if (opening) return
    opening = true
    refused = elsewhere = ''
    try {
      const body = { agent: which.agent, id: which.id, force, tmuxSession: split(tmux)[1] || undefined }
      const host = which.host ?? ''
      const session = sessions.put(host, await call<Session>('POST', daemon(host, 'history/resume'), body))
      onopen(session.id)
    } catch (error) {
      if (error instanceof ApiError && error.code === 'open_elsewhere') elsewhere = keyOf(which)
      else refused = `Not resumed: ${reason(error)}`
    }
    opening = false
  }
</script>

{#snippet marked(text: string)}{#each pieces(text, query) as piece, i (i)}{#if i % 2}<mark>{piece}</mark>{:else}{piece}{/if}{/each}{/snippet}

<dialog bind:this={box} {onclose} oncancel={cancel} tabindex="-1" aria-labelledby="resume-title" class={{ reading: phone.current && reading && item }}>
  <div class="top">
    <h2 id="resume-title">Resume a conversation</h2>
  </div>
  <div class="find">
    <label class="search"><Search /><input type="search" bind:this={search} bind:value={query} onkeydown={keys} oninput={() => (picked = '')} placeholder="Search titles, folders and messages" aria-label="Search recorded conversations" /></label>
    {#if sessions.several}
      <div class="by"><Select label="Computer" bind:value={on} set={on !== EVERY} onchange={moved} options={[{ value: EVERY, label: 'Every computer' }, ...sessions.hosts.map((h) => ({ value: h.name, label: h.label, host: h.name, disabled: h.link !== 'live' }))]} /></div>
    {/if}
    <div class="by"><Select label="Agent" bind:value={agent} set={!!agent} options={[{ value: '', label: 'Every agent' }, ...agents.map((a) => ({ value: a.id, label: a.label, mark: a }))]} /></div>
    <div class="by"><Select label="Folder" bind:value={folder} set={!!folder} options={[{ value: '', label: 'Every folder' }, ...folders.map((path) => ({ value: path, label: shortPath(path), icon: Folder }))]} /></div>
  </div>

  <div class="panes">
    <div class="list" bind:this={list} aria-busy={loading}>
      {#each problems as [h, problem] (h)}<p class="problem" role="alert">{sessions.several ? `${sessions.on(h)?.label ?? h}: ` : ''}{problem}</p>{/each}
      {#each days as [name, those] (name)}
        <h3>{name}</h3>
        {#each those as i (keyOf(i))}
          <button class={['plain', 'row', { picked: keyOf(i) === key, missing: i.missing }]} aria-pressed={keyOf(i) === key} onclick={() => pick(i)} ondblclick={() => { if (!i.missing) void open(i) }}>
            <span class="kind" style:--agent-ink={inkOf(i)}><ProgramIcon of={kindOf(i)} /></span>
            <span class="title">{@render marked(i.title || 'Untitled')}</span>
            <span class={['when', { open: i.session }]}>{i.session ? 'Open' : ago(i.updatedAt)}</span>
            <span class="where">{#if sessions.several && on === EVERY}<span class="on"><HostIcon host={i.host ?? ''} small />{sessions.on(i.host ?? '')?.label}</span>{/if}{@render marked(shortPath(i.cwd ?? ''))}</span>
            {#if i.match}<span class="match">{@render marked(i.match.text)}</span>{/if}
          </button>
        {/each}
      {:else}
        {#if !loading && !problems.size}<p class="none">{query || agent || folder || on !== EVERY ? 'No recorded conversation matches.' : 'No agent has recorded a conversation here yet.'}</p>{/if}
      {/each}
      {#if loading}<p class="none" role="status">{query && shown.length ? 'Searching the messages' : 'Looking'}</p>
      {:else if next.size}<button class="more" onclick={more}><History />{query ? 'Search older ones' : 'Show older ones'}</button>{/if}
      {#if without.length}<p class="none without">Without {listed.format(without)}, which {without.length > 1 ? 'are' : 'is'} offline.</p>{/if}
    </div>

    {#if item}
      <section aria-label="The picked conversation">
        <header>
          {#if phone.current}<button class="plain icon" aria-label="Back to the list" onclick={() => (reading = false)}><ArrowLeft /></button>{/if}
          <div>
            <h3>{item.title || 'Untitled'}</h3>
            <p><span style:--agent-ink={inkOf(item)}><ProgramIcon of={kindOf(item)} />{nameOf(item.agent)}</span>{#if sessions.several}<span><HostIcon {host} small />{sessions.on(host)?.label}</span>{/if}<span><Folder />{shortPath(item.cwd ?? '')}</span><span>{new Date(item.updatedAt * 1000).toLocaleString([], { dateStyle: 'medium', timeStyle: 'short' })}</span></p>
          </div>
        </header>
        {#if movable}<MoveBar s={movable} full closed />{/if}
        {#if said?.key === key}
          {#key key}
            <!-- What it came to is at the end -->
            <div class="said" {@attach (node) => { node.scrollTop = node.scrollHeight }}>
              {#if said!.problem}<p class="problem" role="alert">{said!.problem}</p>
              {:else}
                {#each said!.messages as m, i (i)}<div class="block"><Message item={line(m, i)} /></div>
                {:else}<p class="none">Nothing was said in it.</p>{/each}
              {/if}
            </div>
          {/key}
        {:else}<div class="said" aria-busy="true"></div>{/if}
        <footer>
          {#if elsewhere === key}
            <p class="warn" role="alert">It is open outside tmux. Two agents writing to one conversation can damage it.</p>
          {:else if refused}<p class="problem" role="alert">{refused}</p>
          {:else if item.missing}<p>Its folder is gone, so it can only be read.</p>
          {:else if movedTo && !item.session}<p>It was moved to {movedTo} and is there now. This is the copy from before.</p>
          {:else if item.remote}<p>Recorded on another machine. It is fetched first.</p>{/if}
          {#if sessions.several && !item.session && !item.missing && !item.remote && !movedTo && !moving}
            <button onclick={() => (managing.away = { ...movable!, title: item!.title || 'Untitled' })}><ArrowRightLeft />Move</button>
          {/if}
          {#if tmuxSessions.length > 1 && !item.session && !item.missing}
            <div class="into">in <Select label="tmux session" bind:value={tmux} options={[{ value: '', label: 'any tmux session' }, ...tmuxSessions.map(([id, name]) => ({ value: id, label: name }))]} /></div>
          {/if}
          {#if elsewhere === key}<button class="danger" disabled={opening} onclick={() => open(item!, true)}><TriangleAlert />Resume it anyway</button>
          {:else if !item.missing}<button class="primary" disabled={opening || !!moving} onclick={() => open(item!)}>{#if item.session}<ArrowRight />{:else}<Play />{/if}{item.session ? 'Go to it' : opening ? 'Resuming' : 'Resume'}</button>{/if}
        </footer>
      </section>
    {/if}
  </div>
  <CloseButton />
</dialog>

<style>
  dialog { width: min(76rem, calc(100vw - 3rem)); max-width: none; height: min(54rem, calc(100dvh - 3rem)); max-height: none; padding: 0; outline: none; overflow: hidden; }
  dialog[open] { display: flex; flex-direction: column; }
  .top { display: flex; align-items: center; min-height: 2.4rem; margin: 1.1rem 0 0.7rem; padding: 0 4rem 0 1.6rem; }
  h2 { margin: 0; font-size: 1.25rem; line-height: 1.3; }
  .find { display: flex; flex-wrap: wrap; align-items: end; gap: 0.6rem; padding: 0 1.6rem 1rem; border-bottom: 1px solid var(--edge); }
  .search { position: relative; flex: 1 1 18rem; }
  .search :global(svg) { position: absolute; top: 50%; left: 0.85rem; width: 1.1rem; height: 1.1rem; color: var(--quiet); transform: translateY(-50%); pointer-events: none; }
  .search input { width: 100%; padding-left: 2.6rem; }
  .by { flex: 0 1 12rem; min-width: 0; }

  .panes { display: grid; flex: 1; grid-template-columns: minmax(20rem, 5fr) minmax(0, 7fr); min-height: 0; }
  .list { min-width: 0; padding: 0 0.75rem 1rem; overflow-y: auto; border-right: 1px solid var(--edge); background: var(--well); }
  .list h3 { position: sticky; z-index: 1; top: 0; margin: 0 -0.75rem; padding: 0.9rem 1.6rem 0.35rem; background: color-mix(in oklab, var(--well), var(--solid) 60%); color: var(--quiet); font-size: 0.85rem; font-weight: 600; line-height: 1.3; }
  .row {
    display: grid; grid-template-columns: 1.35rem minmax(0, 1fr) auto; gap: 0.1rem 0.75rem; justify-content: stretch; align-items: center;
    width: 100%; padding: 0.55rem 0.85rem; border-radius: 12px; font-weight: 400; line-height: 1.35; text-align: left;
  }
  .kind { display: contents; }
  .row :global(svg) { width: 1.35rem; height: 1.35rem; }
  .row.picked { background: color-mix(in oklab, var(--link) 18%, var(--solid)); }
  .title, .where { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .title { font-size: 1.02rem; font-weight: 600; }
  .when { color: var(--quiet); font-size: 0.85rem; font-variant-numeric: tabular-nums; }
  .when.open { color: var(--done); font-weight: 600; }
  .where, .match { grid-column: 2 / -1; font-size: 0.87rem; }
  .where { color: var(--quiet); }
  .on { display: inline-flex; gap: 0.3rem; align-items: center; margin-right: 0.7rem; vertical-align: bottom; }
  .row .on :global(svg) { width: 0.95rem; height: 0.95rem; }
  .match { display: -webkit-box; overflow: hidden; margin-top: 0.15rem; -webkit-box-orient: vertical; -webkit-line-clamp: 2; line-clamp: 2; overflow-wrap: anywhere; }
  .missing .title { color: var(--quiet); }
  mark { border-radius: 3px; background: color-mix(in oklab, var(--yellow) 35%, transparent); color: inherit; }
  .none { padding: 1rem 0.85rem; color: var(--quiet); }
  .without { padding-block: 0.25rem 0.5rem; font-size: 0.87rem; }
  .list > .problem { padding: 1rem 0.85rem 0; }
  .more { display: flex; margin: 0.75rem auto 0; }

  section { display: flex; flex-direction: column; min-width: 0; min-height: 0; }
  section header { display: flex; gap: 0.5rem; align-items: start; padding: 1.1rem 1.6rem 0.9rem; }
  section header > div { min-width: 0; }
  section h3 { display: -webkit-box; overflow: hidden; margin: 0; font-size: 1.25rem; font-weight: 700; line-height: 1.3; letter-spacing: -0.01em; -webkit-box-orient: vertical; -webkit-line-clamp: 2; line-clamp: 2; overflow-wrap: anywhere; text-wrap: pretty; }
  section header p { display: flex; flex-wrap: wrap; gap: 0.1rem 1.1rem; margin: 0.35rem 0 0; color: var(--quiet); font-size: 0.9rem; }
  section header span { display: inline-flex; align-items: center; gap: 0.4rem; min-width: 0; overflow-wrap: anywhere; }
  section header span :global(svg) { flex: none; width: 1rem; height: 1rem; }
  .said { display: flex; flex: 1; flex-direction: column; gap: 1rem; min-height: 0; padding: 0.5rem 1.6rem 1.4rem; overflow-y: auto; line-height: 1.55; }
  /* A short one stands at the end too, as in the conversation itself */
  .said > :global(:first-child) { margin-top: auto; }
  .block { position: relative; display: grid; grid-template-columns: minmax(0, 1fr); }
  footer { display: flex; flex-wrap: wrap; align-items: center; justify-content: flex-end; gap: 0.6rem 0.9rem; padding: 0.8rem 1.6rem; border-top: 1px solid var(--edge); }
  footer p { flex: 1 1 14rem; margin: 0; color: var(--quiet); font-size: 0.92rem; line-height: 1.4; }
  footer .problem { color: var(--failed); }
  footer .warn { color: var(--text); }
  .into { display: flex; align-items: center; gap: 0.5rem; color: var(--quiet); font-size: 0.92rem; max-width: 16rem; }

  :global(:root[data-phone]) dialog { width: 100%; max-width: 100%; height: 100dvh; margin: 0; border: 0; border-radius: 0; }
  :global(:root[data-phone]) .top { padding: max(0.6rem, env(safe-area-inset-top)) 0.4rem 0.4rem 1rem; }
  :global(:root[data-phone]) h2 { font-size: 1.3rem; }
  :global(:root[data-phone]) .find { gap: 0.5rem; padding: 0 1rem 0.7rem; }
  :global(:root[data-phone]) .search { flex-basis: 100%; }
  :global(:root[data-phone]) .by { flex: 1 1 8.5rem; max-width: none; }
  :global(:root[data-phone]) .panes { grid-template-columns: minmax(0, 1fr); }
  :global(:root[data-phone]) .list { padding: 0 0.25rem max(1rem, env(safe-area-inset-bottom)); border: 0; }
  :global(:root[data-phone]) .list h3 { margin: 0 -0.25rem; padding-inline: 1rem; }
  :global(:root[data-phone]) .row { padding-inline: 0.75rem; }
  /* The list stays where it was scrolled to */
  :global(:root[data-phone]) dialog:not(.reading) section { display: none; }
  :global(:root[data-phone]) .reading :is(.top, .find) { display: none; }
  :global(:root[data-phone]) .reading .panes { grid-template-rows: minmax(0, 1fr); }
  :global(:root[data-phone]) .reading .list { visibility: hidden; grid-area: 1 / 1; }
  :global(:root[data-phone]) .reading section { z-index: 1; grid-area: 1 / 1; background: var(--solid); }
  :global(:root[data-phone]) section header { padding: max(0.6rem, env(safe-area-inset-top)) 1rem 0.6rem 0.4rem; }
  :global(:root[data-phone]) section h3 { font-size: 1.12rem; }
  :global(:root[data-phone]) .said { padding-inline: 1rem; }
  :global(:root[data-phone]) footer { padding: 0.7rem 1rem max(0.7rem, env(safe-area-inset-bottom)); }
  :global(:root[data-phone]) footer > button { flex: 1 1 100%; min-height: 46px; }
  :global(:root[data-phone]) .into { flex: 1; min-width: 0; max-width: none; }
</style>
