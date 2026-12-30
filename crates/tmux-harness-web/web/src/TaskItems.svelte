<script lang="ts">
  import { ArrowDown, ChevronUp, LoaderCircle } from '@lucide/svelte'
  import { tick, untrack } from 'svelte'
  import Message from './Message.svelte'
  import Skeleton from './Skeleton.svelte'
  import Work from './Work.svelte'
  import { backoff, listen, pause } from './lib/api'
  import { Follow } from './lib/follow.svelte'
  import { adoptItem, hostOf } from './lib/hosts'
  import { before, join, keep, latest, PAGE, seen, type Latest } from './lib/subagents'
  import { taskPath, type TaskFrame } from './lib/tasks'
  import { blocks, merge } from './lib/timeline'
  import type { Item, Task } from './lib/types'

  /** The conversation of a subagent, read-only and live. */
  let { conversation, id, task, onlink }: {
    conversation: string
    /** The task or the call that started it. */
    id: string
    /** Unless the session has forgotten it. */
    task: Task | undefined
    onlink: (problem: string) => void
  } = $props()

  /** Near to the top the messages before come by themselves. */
  const NEAR = 600

  let items = $state.raw<Item[]>([])
  let earlier = $state(0)
  let note = $state('')
  let paging = $state(false)
  let list = $derived(blocks(items))

  let scroller: HTMLElement
  const follow = new Follow(48)

  async function show(next: Latest) {
    // The event of a scroll comes a frame later: do not take back what it started
    follow.scrolled()
    // Earlier messages came in above: what one reads stays in place
    const below = follow.atEnd ? undefined : scroller.scrollHeight - scroller.scrollTop
    const older = next.items.length && items.length && next.items[0]!.id !== items[0]!.id
    items = next.items
    earlier = next.earlier
    await tick()
    if (follow.atEnd) follow.toEnd()
    else if (older && below !== undefined) scroller.scrollTop = scroller.scrollHeight - below
  }

  async function older() {
    if (paging || !earlier || !items.length) return
    const [from, key] = [{ items, earlier }, `${conversation} ${id}`]
    paging = true
    try {
      const page = await before(conversation, id, from)
      // Meanwhile it may be another one, or have begun anew
      if (key !== `${conversation} ${id}` || items[0]?.id !== from.items[0]!.id) return
      const known = new Set(items.map((item) => item.id))
      await show({ items: [...page.items.filter((item) => !known.has(item.id)), ...items], earlier: page.earlier })
    } catch {
      // The button stays, to try again
    } finally {
      paging = false
    }
  }
  function scrolled() {
    // It hears of this event only after us
    follow.scrolled()
    if (!follow.atEnd && scroller.scrollTop < NEAR) void older()
  }

  $effect(() => {
    const [of, which] = [conversation, id]
    const stop = new AbortController()
    untrack(() => {
      note = ''
      void show(seen(of, which) ?? { items: [], earlier: 0 })
      void live(of, which, stop.signal)
    })
    return () => {
      stop.abort()
      keep(of, which, untrack(() => ({ items, earlier })))
    }
  })

  /** Shows the latest messages, then follows what comes. The messages do not wait for the stream. */
  async function live(of: string, which: string, signal: AbortSignal) {
    let came = false
    latest(of, which, task?.transcript).then((page) => {
      if (signal.aborted || came || !page.items.length) return
      void show(join({ items, earlier }, page, merge))
    }, () => {})
    for (let failures = 0; !signal.aborted; failures++) {
      let gone = false
      // After a gap as many as there are, so that what one reads stays
      const last = came ? Math.max(PAGE, items.length) : PAGE
      const { opened } = await listen(`${taskPath(of, which, 'stream')}?last=${last}`, (frame: TaskFrame) => {
        if (frame.type === 'gone') return void (gone = true)
        failures = 0
        came = true
        onlink('')
        const news = frame.items.map((item) => adoptItem(hostOf(of), item))
        void show(frame.reset ? join({ items, earlier }, { items: news, earlier: frame.earlier ?? 0 }, merge) : { items: merge(items, news), earlier })
        note = items.length ? '' : 'No output yet'
      }, signal)
      if (signal.aborted) return
      if (gone && task?.status !== 'running') return void (note = items.length ? '' : 'No longer available')
      if (gone && !came) note = items.length ? '' : 'Starting…'
      // The daemon of another host may be older than the stream, and one that ended has no news
      const over = !came && !opened && items.length && task?.status !== 'running'
      if (!gone && !over && (came || failures > 1)) onlink('Reconnecting')
      await pause(backoff(failures), signal)
    }
  }
</script>

<div class="wrap">
  <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
  <div class="talk" bind:this={scroller} {@attach follow.attach} onscroll={scrolled} tabindex="0" role="log" aria-label="Subagent activity" aria-live="off">
    <div class="all">
      {#if earlier}<button class="plain older" aria-busy={paging} onclick={() => { follow.atEnd = false; void older() }}>{#if paging}<LoaderCircle class="spin" />{:else}<ChevronUp />{/if}Show earlier messages</button>{/if}
      {#each list as block, n (block.id)}
        <div class="block">
          {#if block.type === 'work'}<Work items={block.items} {conversation} whole />
          {:else if block.type === 'notes'}{#each block.items as item (item.id)}<Message {item} />{/each}
          {:else}<Message item={block.item} closing={n === list.length - 1 && task?.status !== 'running'} />{/if}
        </div>
      {/each}
      {#if note}<p class="quiet">{note}</p>{:else if !list.length}<Skeleton label="Loading activity" />{/if}
    </div>
  </div>
  {#if !follow.atEnd}<button class="follow" onclick={follow.toEnd}><ArrowDown />Follow</button>{/if}
</div>

<style>
  .wrap { position: relative; display: flex; flex: 1; min-height: 0; }
  .all { display: flex; flex-direction: column; gap: 0.75rem; }
  .talk { flex: 1; min-width: 0; padding: 0.9rem 1rem; overflow-y: auto; overflow-anchor: none; background: var(--solid); line-height: 1.45; }
  .talk:focus-visible { outline-offset: -2px; }
  .block { position: relative; flex: none; display: grid; grid-template-columns: minmax(0, 1fr); gap: 0.4rem; }
  .older { align-self: center; flex: none; color: var(--link); }
  .follow { position: absolute; bottom: 0.6rem; left: 50%; min-height: 2.1rem; border-radius: 999px; box-shadow: var(--shadow); font-size: 0.9rem; translate: -50% 0; }
</style>
