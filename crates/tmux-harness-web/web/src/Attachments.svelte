<script lang="ts">
  import { ClipboardPaste, File as FileIcon, Paperclip, Plus, RotateCw, X } from '@lucide/svelte'
  import { dataUrl, size } from './lib/attachment'
  import { getViewer } from './ImageViewer.svelte'
  import { context, menu } from './lib/menu.svelte'
  import type { MenuItem } from './lib/menu'
  import { attachmentMenu } from './lib/menus'
  import { canPaste, pastedImages } from './lib/paste'
  import { rich } from './lib/rich'
  import { toast } from './lib/toasts.svelte'
  import type { Tray } from './lib/uploads.svelte'

  // Its parts are children of the composer's form: the chips on a line of their own, then the button
  let { tray }: { tray: Tray } = $props()
  let picker: HTMLInputElement
  export const choose = () => picker.click()
  const view = getViewer()

  function picked() {
    tray.add(picker.files ?? [])
    picker.value = ''
  }
  /** Elsewhere images are pasted into the prompt. */
  const pastes = canPaste() && !rich && matchMedia('(pointer: coarse)').matches
  const ways = (): MenuItem[] => [
    { label: 'Photos and files', icon: Paperclip, run: () => picker.click() },
    ...(pastes ? [{ label: 'Paste image', icon: ClipboardPaste, run: async () => tray.add(await pastedImages()) }] : []),
  ]
  function attach(event: MouseEvent) {
    if (!pastes) return picker.click()
    const { left, top } = (event.currentTarget as Element).getBoundingClientRect()
    menu.open({ x: left, y: top }, ways())
  }
</script>

{#if tray.items.length}
  <ul aria-label="Attachments">
    {#each tray.items as a (a.key)}
      <li class={a.state} aria-label={a.name} {@attach context(() => attachmentMenu(a, { retry: () => tray.retry(a), remove: () => tray.remove(a) }))}>
        {#if a.thumb}<button type="button" class="plain look" aria-label="Open {a.name}" onclick={async () => view({ id: `${a.key}`, url: await dataUrl(a.file), alt: a.name, replace: (file) => { if (!tray.replace(a, file)) toast('It was sent already, as it was.') } })}><img src={a.thumb} alt="" /></button>{:else}<span class="kind"><FileIcon /></span>{/if}
        <span class="about">
          <span class="name" title={a.name}>{a.name}</span>
          {#if a.state === 'failed'}
            <span class="error" role="alert" title={a.error}>{a.error}</span>
          {:else}
            <span class="size">{size(a.file.size)}{a.state === 'done' ? '' : a.state === 'queued' ? ', waiting' : a.state === 'held' ? ', goes with the prompt' : `, ${Math.floor(a.progress * 100)}%`}</span>
          {/if}
        </span>
        {#if a.state === 'failed'}<button type="button" class="plain icon" aria-label="Try {a.name} again" onclick={() => tray.retry(a)}><RotateCw /></button>{/if}
        <button type="button" class="plain icon" aria-label="Remove {a.name}" onclick={() => tray.remove(a)}><X /></button>
        {#if a.state === 'uploading' || a.state === 'queued'}<progress max="1" value={a.progress} aria-label="Uploading {a.name}"></progress>{/if}
      </li>
    {/each}
  </ul>
{/if}
<button type="button" class="attach plain icon" aria-label="Attach files" title="Attach files (Alt U, or drop or paste them)" {@attach context(ways)} onclick={attach}><Plus /></button>
<input bind:this={picker} type="file" multiple hidden onchange={picked} />

<style>
  ul { display: flex; flex-basis: 100%; flex-wrap: wrap; gap: 0.45rem; max-height: 10rem; margin: 0; padding: 0.1rem; overflow-y: auto; list-style: none; }
  li { position: relative; display: flex; align-items: center; gap: 0.55rem; max-width: min(19rem, 100%); padding: 0.3rem 0.2rem 0.3rem 0.3rem; overflow: hidden; border: 1px solid var(--edge); border-radius: 14px; background: var(--well); }
  li.failed { border-color: color-mix(in oklab, var(--failed) 65%, transparent); }
  img, .kind { flex: none; width: 2.75rem; height: 2.75rem; border-radius: 10px; }
  img { object-fit: cover; }
  .kind { display: grid; place-content: center; background: color-mix(in oklab, var(--link) 16%, transparent); color: var(--link); }
  .about { display: grid; min-width: 0; line-height: 1.3; }
  .name { overflow: hidden; font-size: 0.9rem; text-overflow: ellipsis; white-space: nowrap; }
  .size, .error { color: var(--quiet); font-size: 0.78rem; font-variant-numeric: tabular-nums; }
  .error { display: -webkit-box; overflow: hidden; -webkit-box-orient: vertical; -webkit-line-clamp: 2; line-clamp: 2; color: var(--failed); }
  li button { flex: none; width: 2.1rem; min-height: 2.1rem; }
  li .look { width: auto; min-height: 0; padding: 0; border: 0; border-radius: 10px; cursor: zoom-in; }
  .look img { display: block; }
  progress { position: absolute; bottom: 0; left: 0; width: 100%; height: 3px; border: 0; background: none; appearance: none; }
  progress::-webkit-progress-bar { background: none; }
  progress::-webkit-progress-value { background: var(--link); transition: width 0.2s; }
  progress::-moz-progress-bar { background: var(--link); }
  /* A phone has no height to spare: one row, scrolled sideways */
  @media (max-width: 50rem) {
    ul { flex-wrap: nowrap; overflow-x: auto; }
    li { flex: none; max-width: 11rem; gap: 0.4rem; }
    img, .kind { width: 2.25rem; height: 2.25rem; }
  }
  /* Filled, so that it reads as a button and not as text */
  .attach { background: var(--knob); }
  .attach :global(svg) { width: 1.5rem; height: 1.5rem; stroke-width: 2.4; }
  .attach:hover { background: color-mix(in oklab, var(--text) 10%, var(--knob)); }
</style>
