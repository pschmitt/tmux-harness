<script module lang="ts">
  import type { Item } from './lib/types'

  /** How many messages it starts with: little enough for a slow connection. */
  const FIRST = 60
  /** The end of the latest few that were open: one that is opened again shows that until the news is in. */
  const seen = new Map<string, Item[]>()
  function keep(key: string, items: Item[]) {
    seen.delete(key)
    if (items.length) seen.set(key, items.slice(-FIRST))
    if (seen.size > 5) seen.delete(seen.keys().next().value!)
  }
</script>

<script lang="ts">
  import { ArrowDown, ChevronUp } from '@lucide/svelte'
  import { tick, untrack } from 'svelte'
  import Message from './Message.svelte'
  import Skeleton from './Skeleton.svelte'
  import Work from './Work.svelte'
  import { backoff, call, listen, pause, reason } from './lib/api'
  import { Follow } from './lib/follow.svelte'
  import { adoptItem, hostOf } from './lib/hosts'
  import { taskPath, type TaskFrame } from './lib/tasks'
  import { blocks, merge } from './lib/timeline'
  import type { Task } from './lib/types'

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
  let note = $state('')
  let last = $state(FIRST)
  let open = $state(false)
  let list = $derived(blocks(items))

  let scroller: HTMLElement
  const follow = new Follow(48)

  const take = (list: Item[]) => list.map((item) => adoptItem(hostOf(conversation), item))
  async function show(next: Item[]) {
    // The event of a scroll comes a frame later: do not take back what it started
    follow.scrolled()
    // Earlier messages came in above: what one reads stays in place
    const below = follow.atEnd ? undefined : scroller.scrollHeight - scroller.scrollTop
    const older = next.length && items.length && next[0]!.id !== items[0]!.id
    items = next
    await tick()
    if (follow.atEnd) follow.toEnd()
    else if (older && below !== undefined) scroller.scrollTop = scroller.scrollHeight - below
  }

  $effect(() => {
    const key = `${conversation} ${id}`
    untrack(() => { if (!items.length && seen.has(key)) void show(seen.get(key)!) })
    return () => keep(key, untrack(() => items))
  })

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
    const [stream, least] = [taskPath(conversation, id, 'stream'), last]
    const stop = new AbortController()
    void (async () => {
      let came = false
      for (let failures = 0; !stop.signal.aborted; failures++) {
        let gone = false
        // After a gap as many as there are, so that what one reads stays
        const { opened } = await listen(`${stream}?last=${Math.max(least, untrack(() => items.length))}`, (frame: TaskFrame) => {
          if (frame.type === 'gone') return void (gone = true)
          failures = 0
          came = true
          onlink('')
          if (frame.reset) earlier = frame.earlier ?? 0
          void show(frame.reset ? take(frame.items) : merge(items, take(frame.items)))
          note = items.length ? '' : 'It has not said anything yet'
        }, stop.signal, () => (open = true))
        open = false
        if (stop.signal.aborted) return
        if (gone && untrack(() => task?.status) !== 'running') return void (note = items.length ? '' : 'Nothing is left of what it did')
        if (gone && !came) note = 'It is starting'
        else if (!opened && !came && failures === 1) {
          try {
            return void (note = await once())
          } catch (error) {
            note = reason(error)
          }
        }
        if (!gone && (came || failures > 1)) onlink('Reconnecting')
        await pause(backoff(failures), stop.signal)
      }
    })()
    return () => stop.abort()
  })
</script>

<div class="wrap">
  <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
  <div class="talk" bind:this={scroller} {@attach follow.attach} tabindex="0" role="log" aria-label="What the subagent does" aria-live="off">
    <div class="all">
      {#if earlier}<button class="plain older" onclick={() => { follow.atEnd = false; last += 1000 }}><ChevronUp />Show earlier messages</button>{/if}
      {#each list as block, n (block.id)}
        <div class="block">
          {#if block.type === 'work'}<Work items={block.items} {conversation} whole />
          {:else if block.type === 'notes'}{#each block.items as item (item.id)}<Message {item} />{/each}
          {:else}<Message item={block.item} closing={n === list.length - 1 && task?.status !== 'running'} />{/if}
        </div>
      {/each}
      {#if note}<p class="quiet">{note}</p>{:else if !list.length}<Skeleton label="Loading what it did" step={open ? 'Loading' : 'Connecting'} />{/if}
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
