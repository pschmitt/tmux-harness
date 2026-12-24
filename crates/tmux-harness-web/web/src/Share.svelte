<script lang="ts">
  import { File as FileIcon, Text } from '@lucide/svelte'
  import AgentMark from './AgentMark.svelte'
  import StateIcon from './StateIcon.svelte'
  import { grouped, sessions } from './lib/sessions.svelte'
  import { lastOpen, shared } from './lib/shared.svelte'
  import { shortPath } from './lib/timeline'
  import { tray } from './lib/uploads.svelte'

  let { onopen }: { onopen: (id: string) => void } = $props()

  let box: HTMLDialogElement
  const last = lastOpen()
  let all = $derived(grouped(sessions.all).flatMap((g) => g.sessions).sort((a, b) => Number(b.id === last) - Number(a.id === last)))

  /** Into the prompt; nothing is sent. */
  function take(id: string) {
    tray(id).add(shared.files)
    if (shared.text) {
      const key = `draft:${id}`
      localStorage.setItem(key, [localStorage.getItem(key), shared.text].filter(Boolean).join('\n'))
    }
    box.close()
    onopen(id)
  }
</script>

<dialog bind:this={box} {@attach (node) => (node as HTMLDialogElement).showModal()} onclose={() => shared.drop()} aria-labelledby="share-title" onclick={(e) => { if (e.target === box) box.close() }}>
  <h2 id="share-title">Add to which conversation?</h2>
  <ul class="what" aria-label="Shared">
    {#each shared.files as file, i (i)}<li><FileIcon /><span>{file.name}</span></li>{/each}
    {#if shared.text}<li><Text /><span>{shared.text}</span></li>{/if}
  </ul>
  <div class="talks">
    {#each all as s (s.id)}
      <button type="button" class={['plain', s.state]} onclick={() => take(s.id)}>
        <AgentMark agent={s.agent} color={s.color} />
        <span class="name"><span>{s.title || s.windowName}</span> <small>{shortPath(s.cwd)}{sessions.several ? ` on ${sessions.on(s.host)?.label}` : ''}</small></span>
        <StateIcon state={s.state} />
      </button>
    {:else}<p class="quiet">No conversation is open.</p>{/each}
  </div>
  <div class="actions"><button type="button" onclick={() => box.close()}>Cancel</button></div>
</dialog>

<style>
  button:focus-visible { outline-offset: -2px; }
  dialog { padding: 1.1rem; }
  dialog[open] { display: flex; flex-direction: column; }
  h2 { margin: 0 0.4rem 0.6rem; font-size: 1.2rem; }
  .what { display: grid; gap: 0.25rem; margin: 0 0.4rem 0.6rem; padding: 0; color: var(--quiet); font-size: 0.92rem; list-style: none; }
  .what li { display: flex; align-items: center; gap: 0.5rem; min-width: 0; }
  .what span { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .talks { min-height: 0; overflow-y: auto; }
  .talks button { display: flex; justify-content: flex-start; gap: 0.7rem; width: 100%; min-height: 3.25rem; padding: 0.3rem 0.5rem; line-height: 1.3; text-align: left; }
  .talks button :global(.mark) { display: grid; flex: none; place-items: center; width: 2.1rem; height: 2.1rem; border-radius: 10px; }
  .name { display: grid; flex: 1; min-width: 0; }
  .name > * { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .name > span { font-weight: 600; }
  small { color: var(--quiet); font-size: 0.85rem; }
  .actions { margin-top: 0.75rem; }
</style>
