<script lang="ts">
  import { ArrowDown, ChevronUp } from '@lucide/svelte'
  import { onMount, tick, untrack } from 'svelte'
  import Message from './Message.svelte'
  import Work from './Work.svelte'
  import { backoff, call, listen, pause, reason } from './lib/api'
  import { adoptItem, hostOf } from './lib/hosts'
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

  let items = $state.raw<Item[]>([])
  let earlier = $state(0)
  let note = $state('Loading what it did')
  let last = $state(300)
  let list = $derived(blocks(items))

  let scroller: HTMLElement
  let atEnd = $state(true)
  let top = 0
  function toEnd() {
    atEnd = true
    scroller?.scrollTo({ top: scroller.scrollHeight })
  }
  function scrolled() {
    if (!scroller) return
    const up = scroller.scrollTop < top
    top = scroller.scrollTop
    if (up || !atEnd) atEnd = scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight < 48
  }
  onMount(() => {
    const resized = new ResizeObserver(() => { if (atEnd) toEnd() })
    resized.observe(scroller)
    return () => resized.disconnect()
  })

  const take = (list: Item[]) => list.map((item) => adoptItem(hostOf(conversation), item))
  async function show(next: Item[]) {
    // The event of a scroll comes a frame later: do not take back what it started
    scrolled()
    // Earlier messages came in above: what one reads stays in place
    const below = atEnd ? undefined : scroller.scrollHeight - scroller.scrollTop
    const older = next.length && items.length && next[0]!.id !== items[0]!.id
    items = next
    await tick()
    if (atEnd) toEnd()
    else if (older && below !== undefined) scroller.scrollTop = scroller.scrollHeight - below
  }

  /** The daemon of another host may be older than the stream. */
  async function once() {
    const transcript = untrack(() => task?.transcript)
    if (!transcript) return 'The harness on that host is too old to show this'
    const page = await call<{ items: Item[]; nextCursor?: number }>('GET', `${taskPath(conversation, transcript, 'items')}?limit=${last}`)
    earlier = page.nextCursor ?? 0
    void show(take(page.items))
    return page.items.length ? '' : 'It has not said anything'
  }

  $effect(() => {
    const path = `${taskPath(conversation, id, 'stream')}?last=${last}`
    const stop = new AbortController()
    void (async () => {
      let seen = false
      for (let failures = 0; !stop.signal.aborted; failures++) {
        let gone = false
        const { opened } = await listen(path, (frame: TaskFrame) => {
          if (frame.type === 'gone') return void (gone = true)
          failures = 0
          seen = true
          onlink('')
          if (frame.reset) earlier = frame.earlier ?? 0
          void show(frame.reset ? take(frame.items) : merge(items, take(frame.items)))
          note = items.length ? '' : 'It has not said anything yet'
        }, stop.signal)
        if (stop.signal.aborted) return
        if (gone && untrack(() => task?.status) !== 'running') return void (note = items.length ? '' : 'Nothing is left of what it did')
        if (gone && !seen) note = 'It is starting'
        else if (!opened && !seen && failures === 1) {
          try {
            return void (note = await once())
          } catch (error) {
            note = reason(error)
          }
        }
        if (!gone && (seen || failures > 1)) onlink('Reconnecting')
        await pause(backoff(failures), stop.signal)
      }
    })()
    return () => stop.abort()
  })
</script>

<div class="wrap">
  <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
  <div class="talk" bind:this={scroller} onscroll={scrolled} onloadcapture={() => { if (atEnd) toEnd() }} tabindex="0" role="log" aria-label="What the subagent does" aria-live="off">
    {#if earlier}<button class="plain older" onclick={() => { atEnd = false; last += 1000 }}><ChevronUp />Show earlier messages</button>{/if}
    {#each list as block, n (block.id)}
      <div class="block">
        {#if block.type === 'work'}<Work items={block.items} {conversation} whole />
        {:else if block.type === 'notes'}{#each block.items as item (item.id)}<Message {item} />{/each}
        {:else}<Message item={block.item} closing={n === list.length - 1 && task?.status !== 'running'} />{/if}
      </div>
    {/each}
    {#if note}<p class="quiet">{note}</p>{/if}
  </div>
  {#if !atEnd}<button class="follow" onclick={toEnd}><ArrowDown />Follow</button>{/if}
</div>

<style>
  .wrap { position: relative; display: flex; flex: 1; min-height: 0; }
  .talk { flex: 1; display: flex; flex-direction: column; gap: 0.75rem; min-width: 0; padding: 0.9rem 1rem; overflow-y: auto; overflow-anchor: none; background: var(--solid); line-height: 1.45; }
  .talk:focus-visible { outline-offset: -2px; }
  .block { position: relative; flex: none; display: grid; grid-template-columns: minmax(0, 1fr); gap: 0.4rem; }
  .older { align-self: center; flex: none; color: var(--link); }
  .follow { position: absolute; bottom: 0.6rem; left: 50%; min-height: 2.1rem; border-radius: 999px; box-shadow: var(--shadow); font-size: 0.9rem; translate: -50% 0; }
</style>
