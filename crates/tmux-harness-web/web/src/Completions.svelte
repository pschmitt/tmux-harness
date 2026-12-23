<script lang="ts">
  import { File, Folder, Sparkles, SquareSlash, SquareTerminal } from '@lucide/svelte'
  import { tick } from 'svelte'
  import type { Choice } from './lib/completion'
  import type { Completer } from './lib/completions.svelte'

  let { completer, id, onchoose }: { completer: Completer; id: string; onchoose: (choice: Choice) => void } = $props()

  const icons = { file: File, dir: Folder, skill: Sparkles, command: SquareSlash, builtin: SquareTerminal }
  let list = $state<HTMLElement>()

  $effect(() => {
    const at = completer.active
    void completer.choices
    void tick().then(() => list?.children[at]?.scrollIntoView({ block: 'nearest' }))
  })
  /** The folder a file is in reads quieter than its name. */
  function parts(path: string) {
    const cut = path.lastIndexOf('/', path.length - 2) + 1
    return [path.slice(0, cut), path.slice(cut)]
  }
</script>

{#if completer.open}
  <!-- The prompt keeps the focus and the keys; this is only pointed at -->
  <!-- svelte-ignore a11y_no_static_element_interactions -->
  <div class="popup" onmousedown={(event) => event.preventDefault()}>
    <ul bind:this={list} {id} role="listbox" aria-label="Completions">
      {#each completer.choices as choice, i (choice.value)}
        {const Icon = $derived(icons[choice.kind])}
        <!-- svelte-ignore a11y_click_events_have_key_events -->
        <li id="{id}-{i}" role="option" aria-selected={i === completer.active} class={choice.kind}
          onpointermove={() => (completer.active = i)} onclick={() => onchoose(choice)}>
          <Icon />
          {#if choice.kind === 'file' || choice.kind === 'dir'}
            {const [folder, name] = $derived(parts(choice.label))}
            <span class="name"><small>{folder}</small>{name}</span>
          {:else}
            <span class="name">{choice.label}</span>
            <span class="about" title={choice.description}>{choice.description}</span>
          {/if}
        </li>
      {/each}
    </ul>
    <p aria-hidden="true"><kbd>↑</kbd><kbd>↓</kbd> choose <kbd>Tab</kbd> insert <kbd>Esc</kbd> close</p>
  </div>
{/if}

<style>
  .popup { position: absolute; z-index: 5; right: 0; bottom: calc(100% + 0.5rem); left: 0; overflow: hidden; border: 1px solid var(--edge); border-radius: 18px; background: var(--solid); box-shadow: var(--shadow); }
  ul { max-height: min(19rem, 38dvh); margin: 0; padding: 0.35rem; overflow-y: auto; overscroll-behavior: contain; list-style: none; }
  li { display: flex; align-items: center; gap: 0.65rem; min-height: 2.5rem; padding: 0.25rem 0.7rem; border-radius: 11px; cursor: pointer; }
  li[aria-selected='true'] { background: color-mix(in oklab, var(--link) 20%, transparent); }
  li :global(svg) { color: var(--quiet); }
  li.dir :global(svg), li.skill :global(svg) { color: var(--link); }
  .name { overflow: hidden; font-family: var(--mono); font-size: 0.9rem; text-overflow: ellipsis; white-space: nowrap; }
  .file .name, .dir .name { min-width: 0; }
  small { color: var(--quiet); font-size: inherit; }
  .about { flex: 1; min-width: 0; overflow: hidden; color: var(--quiet); font-size: 0.85rem; text-overflow: ellipsis; white-space: nowrap; }
  p { display: flex; align-items: center; gap: 0.35rem; padding: 0.35rem 1rem; border-top: 1px solid var(--edge); color: var(--quiet); font-size: 0.78rem; }
  p kbd:not(:first-child) { margin-left: 0.35rem; }
  p kbd + kbd { margin-left: -0.15rem; }
  @media (pointer: coarse) { li { min-height: 2.9rem; } p { display: none; } }
</style>
