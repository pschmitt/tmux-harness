<script lang="ts">
  import { ArrowUp, Folder, Mic, Square, SquareTerminal, Zap } from '@lucide/svelte'
  import Attachments from './Attachments.svelte'
  import BackgroundButton from './BackgroundButton.svelte'
  import Controls from './Controls.svelte'
  import DialogCard from './DialogCard.svelte'
  import Field from './Field.svelte'
  import HostIcon from './HostIcon.svelte'
  import AgentMark from './AgentMark.svelte'
  import LimitHit from './LimitHit.svelte'
  import MenuButton from './MenuButton.svelte'
  import Message from './Message.svelte'
  import NextAsking from './NextAsking.svelte'
  import PromptBox from './PromptBox.svelte'
  import ViewSwitch from './ViewSwitch.svelte'
  import Work from './Work.svelte'
  import { says } from './lib/board'
  import { canDictate } from './lib/dictation.svelte'
  import { hops } from './lib/hop.svelte'
  import { windowPlace } from './lib/hosts'
  import { phone } from './lib/layout'
  import { near } from './lib/near.svelte'
  import type { PanelDock } from './lib/panels.svelte'
  import { prefs } from './lib/prefs.svelte'
  import { ABOVE, opensAt } from './lib/reading'
  import { sessions } from './lib/sessions.svelte'
  import { blocks, shortPath } from './lib/timeline'
  import type { Session } from './lib/types'
  import { tray as trayOf } from './lib/uploads.svelte'

  /** The conversation next to the open one: what a swipe pulls in. Where it opens, or until that is here what the list knows of it.
      Its header and its prompt are made of the same parts as the real ones, so that nothing changes when it is there. */
  let { s, before, dock }: { s: Session; before: boolean; dock: PanelDock } = $props()
  let all = $derived(blocks(near.of(s.id) ?? []))
  let first = $derived(opensAt(s.id, all))
  let end = $derived(all.slice(Math.min(-8, first ? all.findIndex((b) => b.id === first) - all.length : 0)))
  let tray = $derived(trayOf(s.id))
  let text = $derived(localStorage.getItem(`draft:${s.id}`) ?? '')
  let filled = $derived(!!text.trim() || tray.items.length > 0)
  let quick = $derived(s.state !== 'working' && !s.dialog && !filled ? (s.options ?? []) : [])
  const nothing = () => {}
  /** Down from its end to where it will open. */
  function opening(column: HTMLElement) {
    const at = first && column.querySelector<HTMLElement>(`[data-first="${CSS.escape(first)}"]`)
    const place = () => {
      const more = column.offsetHeight - column.parentElement!.clientHeight
      const start = at ? at.offsetTop - column.offsetTop - ABOVE : more
      column.style.translate = start < more - 8 ? `0 ${more - start}px` : ''
    }
    const resized = new ResizeObserver(place)
    resized.observe(column)
    resized.observe(column.parentElement!)
    return () => resized.disconnect()
  }
</script>

<div class={['beside', { before }]} aria-hidden="true" inert>
  <header class={s.state}>
    <MenuButton current={s.id} />
    <AgentMark agent={s.agent} color={s.color} state={s.state} />
    <div class="about">
      <b>{s.title || s.windowName}</b>
      <p>
        {#if s.quick}<span class="quick"><Zap />Keep</span>{/if}
        {#if sessions.several}<span class="host"><HostIcon host={s.host} /><i>{sessions.on(s.host)?.label}</i></span>{/if}
        <span class="window"><SquareTerminal /><i>{windowPlace(s.tmuxSessionName || s.tmuxSession, s.windowIndex)}</i></span>
        {#if !phone.current}<span><Folder /><i>{s.quick ? 'Temporary folder' : shortPath(s.cwd)}</i></span>{/if}
      </p>
    </div>
    <BackgroundButton {dock} session={s} />
    <ViewSwitch session={s} view="chat" />
  </header>
  <div class="end">
    <div class={['column', { whole: all.length && all.length === end.length }]} {@attach opening}>
      {#each end as block, n (block.id)}
        <div class="block" data-first={block.id === first ? first : undefined}>
          <svelte:boundary>
            {#if block.type === 'work'}<Work items={block.items} conversation={s.id} />
            {:else if block.type === 'notes'}{#each block.items.slice(-2) as item (item.id)}<Message {item} session={s} />{/each}
            {:else}<Message item={block.item} closing={n === end.length - 1 && s.state !== 'working'} session={s} />{/if}
            {#snippet failed()}{/snippet}
          </svelte:boundary>
        </div>
      {:else}<p>{says(s).text}</p>{/each}
      {#if end.length && s.state === 'working'}<div class="busy"><i></i><i></i><i></i><span>Working</span></div>{/if}
    </div>
  </div>
  {#if !hops.moving(s)}
    <div class="foot">
      {#if s.dialog}<DialogCard dialog={s.dialog} still onrespond={async () => false} />{/if}
      {#if !s.dialog || !phone.current}
        {#if quick.length}<div class="options">{#each quick as option (option.value)}<button>{option.label}</button>{/each}</div>{/if}
        <PromptBox session={s}>
          <Attachments {tray} />
          <Field value={text} onlook={nothing} onpaste={nothing} placeholder={s.dialog ? 'Answer the question first' : `Message ${s.label ?? s.agent}…`} />
          {#if canDictate() && !filled}<button type="button" class="icon mic"><Mic /></button>{/if}
          {#if s.state === 'working' && !filled}<button type="button" class="icon stop"><Square fill="currentColor" /></button>
          {:else}<button type="button" class="icon send" disabled={!filled || !!s.dialog || tray.failed}><ArrowUp /></button>{/if}
          {#snippet row()}<Controls session={s} inside still />{/snippet}
        </PromptBox>
        <div class="under">{#if prefs.promptBox === 'compact'}<Controls session={s} still />{:else}<LimitHit session={s} />{/if}<NextAsking current={s.id} /></div>
      {/if}
    </div>
  {/if}
</div>

<style>
  .beside { position: absolute; z-index: 1; inset: 0 auto 0 calc(100% + var(--gap)); display: flex; flex-direction: column; width: 100%; background: var(--pane); pointer-events: none; }
  .before { left: calc(-100% - var(--gap)); }
  header { display: flex; align-items: center; gap: 0.75rem; min-height: var(--head); padding: 0.3rem 0.9rem 0.3rem 1.25rem; border-bottom: 1px solid var(--edge); }
  header :global(.mark) { flex: none; width: 2rem; height: 2rem; border-radius: 11px; }
  .about { flex: 1; min-width: 0; line-height: 1.3; }
  b { display: block; overflow: hidden; font-size: 1.05rem; font-weight: 650; text-overflow: ellipsis; white-space: nowrap; }
  .about p { display: flex; gap: 0.9rem; overflow: hidden; color: var(--quiet); font-size: 0.85rem; white-space: nowrap; }
  .about p > * { display: inline-flex; flex-shrink: 9; align-items: center; gap: 0.35rem; min-width: 0; }
  .about .host { flex-shrink: 0; max-width: 40%; }
  .about .window { flex-shrink: 1; font-family: var(--mono); }
  .about i { overflow: hidden; font-style: normal; text-overflow: ellipsis; }
  .about .quick { flex: none; gap: 0.3rem; padding: 0 0.5rem; border-radius: 7px; background: color-mix(in oklab, var(--link) 20%, transparent); color: var(--link); font-weight: 600; }
  /* Where the end of the conversation will be */
  .end { display: flex; flex: 1; flex-direction: column; justify-content: flex-end; min-height: 0; overflow: hidden; mask: linear-gradient(transparent, #000 0.9rem calc(100% - 1rem), transparent); }
  .column { display: grid; flex: none; grid-template-columns: minmax(0, 1fr); gap: 0.85rem; width: 100%; max-width: 54rem; margin-inline: auto; padding: 0.9rem 1.25rem 1rem; line-height: 1.45; overflow-wrap: anywhere; }
  /* A short one begins at the top, as it will */
  .whole { margin-bottom: auto; }
  .block { position: relative; display: grid; grid-template-columns: minmax(0, 1fr); gap: 0.4rem; }
  .busy { display: flex; align-items: center; gap: 0.25rem; color: var(--quiet); }
  .busy i { width: 0.4rem; height: 0.4rem; border-radius: 50%; background: var(--working); }
  .busy span { margin-left: 0.5rem; }
  /* As the real one, in ConversationView */
  .foot { display: grid; flex: none; gap: 0.4rem; width: 100%; max-width: 54rem; max-height: 75%; margin-inline: auto; padding: 0.25rem 1.5rem 0.6rem; }
  .under { display: flex; align-items: center; gap: 0.5rem; min-width: 0; }
  .under > :global(.controls) { flex: 1; }
  .under:not(:has(> *)) { display: none; }
  .options { display: flex; flex-wrap: wrap; gap: 0.45rem; }
  .options button { border-radius: 999px; }
  @media (max-width: 50rem) {
    header { gap: 0.4rem; padding-inline: 0.75rem 0.5rem; }
    header :global(.mark) { width: 1.75rem; height: 1.75rem; border-radius: 9px; }
    b { font-size: 1rem; }
    .column { padding-inline: 0.9rem; }
    .foot { gap: 0.25rem; max-height: 85%; padding: 0 0.75rem 0.35rem; }
    .foot:not(:has(> .under > :global(*))) { padding-bottom: 0.6rem; }
    .options { flex-wrap: nowrap; overflow: hidden; }
    .options button { flex: none; }
  }
</style>
