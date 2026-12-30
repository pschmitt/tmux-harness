<script lang="ts">
  import { untrack } from 'svelte'
  import { File as FileIcon, Text } from '@lucide/svelte'
  import CloseButton from './CloseButton.svelte'
  import AgentMark from './AgentMark.svelte'
  import StateIcon from './StateIcon.svelte'
  import { composer } from './lib/menus'
  import { passed, withQuote } from './lib/quote'
  import { grouped, sessions } from './lib/sessions.svelte'
  import { lastOpen, shared } from './lib/shared.svelte'
  import { shortPath } from './lib/timeline'
  import { tray } from './lib/uploads.svelte'

  let { onopen }: { onopen: (id: string) => void } = $props()

  let box: HTMLDialogElement
  const last = lastOpen()
  const part = passed(shared.text, location.origin)
  let quote = $state(part.quote)
  let all = $derived(grouped(sessions.all).flatMap((g) => g.sessions).sort((a, b) => Number(b.id === last) - Number(a.id === last)))

  /** The dialog goes a moment later. Whatever changes until then, a share is taken once. */
  let taken = false

  /** Into the prompt; nothing is sent. */
  function take(id: string) {
    if (taken) return
    taken = true
    tray(id).add(shared.files)
    // The prompt of the open conversation is on the page already and does not read the draft again
    const put = location.hash === `#/s/${encodeURIComponent(id)}` ? (quote && composer.quote) || composer.put : undefined
    if (part.text && put) put(part.text)
    else if (part.text) {
      const key = `draft:${id}`
      const before = localStorage.getItem(key) ?? ''
      localStorage.setItem(key, quote ? withQuote(before, part.text) : [before, part.text].filter(Boolean).join('\n'))
    }
    box.close()
    onopen(id)
  }
  // Chosen in Android's own list already. If it is gone meanwhile, the question is still here
  $effect(() => { if (shared.to && sessions.find(shared.to)) untrack(() => take(shared.to)) })
</script>

<dialog class="window" bind:this={box} {@attach (node) => (node as HTMLDialogElement).showModal()} onclose={() => shared.drop()} aria-labelledby="share-title">
  <div class="head"><h2 id="share-title">Add to which conversation?</h2></div>
  <ul class="what" aria-label="Shared">
    {#each shared.files as file, i (i)}<li><FileIcon /><span>{file.name}</span></li>{/each}
    {#if part.text}<li><Text /><span>{part.text}</span></li>{/if}
  </ul>
  {#if part.text}<label><input type="checkbox" bind:checked={quote} />As a quote</label>{/if}
  <div class="talks">
    {#each all as s (s.id)}
      <button type="button" class={['plain', s.state]} onclick={() => take(s.id)}>
        <AgentMark agent={s.agent} color={s.color} />
        <span class="name"><span>{s.title || s.windowName}</span> <small>{shortPath(s.cwd)}{sessions.several ? ` on ${sessions.on(s.host)?.label}` : ''}</small></span>
        <StateIcon state={s.state} />
      </button>
    {:else}<p class="quiet">No conversation is open.</p>{/each}
  </div>
  <CloseButton />
</dialog>

<style>
  button:focus-visible { outline-offset: -2px; }
  dialog[open] { display: flex; flex-direction: column; }
  h2 { margin: 0 0.4rem 0.6rem; font-size: 1.2rem; }
  .what { display: grid; gap: 0.25rem; margin: 0 0.4rem 0.6rem; padding: 0; color: var(--quiet); font-size: 0.92rem; list-style: none; }
  .what li { display: flex; align-items: center; gap: 0.5rem; min-width: 0; }
  .what span { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  label { display: flex; align-items: center; gap: 0.6rem; min-height: 2.75rem; margin: 0 0.4rem 0.3rem; }
  label input { width: 1.15rem; height: 1.15rem; margin: 0; }
  .talks { min-height: 0; overflow-y: auto; }
  .talks button { display: flex; justify-content: flex-start; gap: 0.7rem; width: 100%; min-height: 3.25rem; padding: 0.3rem 0.5rem; line-height: 1.3; text-align: left; }
  .talks button :global(.mark) { display: grid; flex: none; place-items: center; width: 2.1rem; height: 2.1rem; border-radius: 10px; }
  .name { display: grid; flex: 1; min-width: 0; }
  .name > * { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .name > span { font-weight: 600; }
  small { color: var(--quiet); font-size: 0.85rem; }
  .actions { margin-top: 0.75rem; }
</style>
