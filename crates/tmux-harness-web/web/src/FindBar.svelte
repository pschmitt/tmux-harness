<script lang="ts">
  import { ArrowDown, ArrowUp, LoaderCircle, X, History } from '@lucide/svelte'
  import { onMount, tick, untrack } from 'svelte'
  import type { Conversation } from './lib/conversation.svelte'
  import { hits, pattern, type Hit } from './lib/find'
  import { mark, plain, ranges, show, unmark } from './lib/found'

  let { talk, scroller, text, onolder, onshow, onclose }: {
    talk: Conversation
    scroller: HTMLElement
    /** What to look for first. */
    text: string
    /** Loads a page of older messages; false if that failed. */
    onolder: () => Promise<boolean>
    /** The view leaves the end for a match. */
    onshow: () => void
    onclose: () => void
  } = $props()

  /** Pages of older messages, one after the other, before one has to ask for more. */
  const PAGES = 10

  let field: HTMLInputElement
  let typed = $state(untrack(() => text))
  let query = $state(untrack(() => text.trim()))
  let at = $state('')
  let searching = $state(false)

  let all = $derived(hits(talk.items, query, plain))
  let place = $derived(all.findIndex((h) => h.key === at))

  export function focus() {
    field.focus()
    field.select()
  }
  /** Another text from outside. */
  export function look(what: string) {
    typed = what
    query = what.trim()
  }
  onMount(() => {
    if (!text) focus()
    return unmark
  })

  $effect(() => {
    const next = typed.trim()
    const timer = setTimeout(() => (query = next), 180)
    return () => clearTimeout(timer)
  })
  /** Calls off the search and the walk to a match that another one took the place of. */
  let run = 0
  $effect(() => {
    void query
    if (talk.loading) return
    untrack(() => {
      run++
      at = ''
      searching = false
      if (!query) return
      // The latest first: that is where one is
      if (all.length) void go(all.at(-1)!)
      else void older()
    })
    return () => void run++
  })

  async function older() {
    if (searching) return
    const mine = ++run
    const first = all[0]?.key
    searching = true
    for (let page = 0; page < PAGES && talk.older !== undefined; page++) {
      const loaded = await onolder()
      if (mine !== run) return
      if (!loaded || all[0]?.key !== first) break
    }
    searching = false
    const before = first === undefined ? all.length : all.findIndex((h) => h.key === first)
    if (before > 0) void go(all[before - 1]!)
  }
  function earlier() {
    if (place > 0) void go(all[place - 1]!)
    else if (talk.older !== undefined) void older()
    else if (all.length) void go(all.at(-1)!)
  }
  function later() {
    if (all.length) void go(all[(place + 1) % all.length]!)
  }

  const element = (id: string) => scroller.querySelector<HTMLElement>(`[data-item="${CSS.escape(id)}"]`)
  const frame = () => new Promise((done) => setTimeout(done, 16))

  async function go(hit: Hit) {
    const mine = ++run
    searching = false
    at = hit.key
    onshow()
    await tick()
    const wanted = pattern(query)
    if (!wanted) return
    // What is folded unfolds, from the outside in; its content is there a moment later
    const block = scroller.querySelector(`[data-items~="${CSS.escape(hit.id)}"]`)
    const fold = block?.querySelector<HTMLDetailsElement>(':scope > details:not([data-item])')
    if (fold) fold.open = true
    let range: Range | undefined
    let there: HTMLElement | null = null
    for (let tries = 0; tries < 30 && !range; tries++) {
      if (tries) await frame()
      if (mine !== run) return
      there = element(hit.id)
      if (!there) continue
      if (hit.inside && there instanceof HTMLDetailsElement) there.open = true
      // A long prompt is cut short on a touch screen
      block?.querySelector<HTMLElement>(':scope > .more[aria-expanded="false"]')?.click()
      range = ranges(there, wanted)[hit.nth]
    }
    await tick()
    if (mine !== run) return
    if (range) show(range, scroller)
    else (there ?? block)?.scrollIntoView({ block: 'center' })
    paint()
  }

  function paint() {
    const wanted = pattern(query)
    if (!wanted) return unmark()
    const there = new Map([...scroller.querySelectorAll<HTMLElement>('[data-item]')].map((e) => [e.dataset.item, e]))
    const found: Range[] = []
    let one: Range | undefined
    const current = all[place]
    for (const id of new Set(all.map((h) => h.id))) {
      const node = there.get(id)
      if (!node) continue
      const those = ranges(node, wanted)
      found.push(...those)
      if (current?.id === id) one = those[current.nth]
    }
    mark(found, one)
  }
  // Answers grow and steps unfold. The seconds of the working line are no news
  $effect(() => {
    let timer = 0
    const later = () => (timer ||= setTimeout(() => { timer = 0; paint() }, 150) as unknown as number)
    const seen = new MutationObserver((changes) => {
      if (changes.some((c) => !(c.target instanceof Element ? c.target : c.target.parentElement)?.closest('.busy'))) later()
    })
    seen.observe(scroller, { subtree: true, childList: true, characterData: true })
    return () => {
      seen.disconnect()
      clearTimeout(timer)
    }
  })
  $effect(() => {
    void [all, at]
    untrack(paint)
  })

  function onkeydown(event: KeyboardEvent) {
    if (event.key === 'Escape') {
      event.preventDefault()
      onclose()
    } else if (event.key === 'Enter' && !event.isComposing && event.target === field) {
      event.preventDefault()
      if (query !== typed.trim()) query = typed.trim()
      else if (event.shiftKey) later()
      else earlier()
    }
  }
</script>

<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
<div class="findbar" role="search" aria-label="In this conversation" {onkeydown}>
  <input type="search" bind:this={field} bind:value={typed} placeholder="Find in this conversation" aria-label="Find in this conversation" enterkeyhint="search" autocomplete="off" />
  <span class="count" role="status">
    {#if query && !talk.loading}
      {#if place >= 0}{all.length - place} of {all.length}{talk.older !== undefined ? '+' : ''}{:else if !searching}{all.length ? `${all.length} found` : 'Not found'}{/if}
      {#if searching}<LoaderCircle class="spin" /><span class="long">Searching earlier messages</span>{/if}
    {/if}
  </span>
  {#if query && !searching && !all.length && talk.older !== undefined && !talk.loading}<button class="plain more" onclick={older}><History />Search further back</button>{/if}
  <button class="plain icon" aria-label="Earlier match" title="Earlier match (Enter)" disabled={!query || searching || (!all.length && talk.older === undefined)} onclick={earlier}><ArrowUp /></button>
  <button class="plain icon" aria-label="Later match" title="Later match (Shift Enter)" disabled={!all.length} onclick={later}><ArrowDown /></button>
  <button class="plain icon" aria-label="Close the search" title="Close (Esc)" onclick={onclose}><X /></button>
</div>

<style>
  .findbar { display: flex; align-items: center; gap: 0.35rem; padding: 0.35rem 0.6rem 0.35rem 1.25rem; border-bottom: 1px solid var(--edge); }
  input { flex: 1 1 8rem; min-width: 0; min-height: 2.25rem; padding: 0 0.8rem; border-radius: 10px; }
  /* Beside our own X it would be a second one */
  input::-webkit-search-cancel-button { display: none; }
  .count { display: inline-flex; margin-left: 0.4rem; align-items: center; gap: 0.4rem; color: var(--quiet); font-size: 0.86rem; font-variant-numeric: tabular-nums; white-space: nowrap; }
  .count :global(svg) { width: 1rem; height: 1rem; }
  .count :global(.spin) { animation: spin 0.9s linear infinite; }
  @keyframes spin { to { rotate: 1turn; } }
  .more { min-height: 2.25rem; color: var(--link); font-size: 0.86rem; white-space: nowrap; }
  .icon { flex: none; width: 2.25rem; min-height: 2.25rem; padding: 0; }
  @media (max-width: 50rem) { .findbar { gap: 0.2rem; padding: 0.3rem 0.4rem 0.3rem 0.75rem; } .long { display: none; } }
  @media (pointer: coarse) { input, .more, .icon { min-height: 2.75rem; } .icon { width: 2.5rem; } }
</style>
