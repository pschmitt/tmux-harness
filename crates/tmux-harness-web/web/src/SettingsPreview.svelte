<!-- What the settings below it do, in small and at once: a conversation, an open panel, a swipe, voice typing, a notification.
     Like TermuxPP's previews. Only to look at; a swipe plays again when pressed. -->
<script lang="ts" module>
  import type { Hand } from '@lucide/svelte'

  /** `way`: where the finger goes. */
  export interface Swiped { way: 'left' | 'right' | 'up' | 'quote'; name: string; icon: typeof Hand; off?: boolean }
</script>

<script lang="ts">
  import { ArrowDown, ArrowUp, Bell, BellOff, Check, Pointer, RotateCcw, X } from '@lucide/svelte'
  import AgentMark from './AgentMark.svelte'
  import { prefs } from './lib/prefs.svelte'

  let { of, textSize, panelSize, swiped, again }: {
    of: 'look' | 'panels' | 'gestures' | 'voice' | 'bell'
    /** While a slider is moved, the size it is at: percent for a conversation, pixels for a panel. */
    textSize?: number
    panelSize?: number
    /** The last one that was set; `again` counts, to play it anew. */
    swiped?: Swiped
    again?: number
  } = $props()

  let replays = $state(0)
  /** How loud each bar is, as somebody speaks. */
  const loud = [2, 4, 7, 9, 6, 3, 5, 8, 10, 7, 4, 2, 3, 6, 9, 7, 5, 8, 6, 3, 2, 4, 6, 3]
  const log = ['$ npm test', '✓ login    12 passed', '✓ search   30 passed', 'Done in 4.2 s']
</script>

{#snippet lines()}<div class="lines"><b></b><i></i><i></i><i></i></div>{/snippet}

<div class="stick">
  {#if of === 'gestures' && swiped}
    {const Icon = $derived(swiped.icon)}
    <button class="preview" aria-label="Preview: {swiped.name}. Play again" title="Play again" onclick={() => replays++}>
      {#key `${again} ${replays}`}
        <span class={['swipe', swiped.way, { off: swiped.off }]} aria-hidden="true">
          <span class="leaf">{@render lines()}</span>
          <span class="finger"><Pointer /></span>
          <span class="does"><Icon />{swiped.name}</span>
        </span>
      {/key}
      <span class="again"><RotateCcw /></span>
    </button>
  {:else}
    <div class={['preview', of]} role="img" aria-label="Preview">
      {#if of === 'look'}
        <div class="talk" style:font-size="{(textSize ?? prefs.textSize) / prefs.textSize}rem">
          <p class="bubble">Why does the login test fail?</p>
          <p>It looked for the wrong button. I changed it to <code>Sign in</code>, and all 42 tests pass now.</p>
        </div>
        {#if prefs.promptButton !== 'off'}<span class={['jump', prefs.promptButton]}><ArrowUp />Your prompt <small>3 of 7</small></span>{/if}
        {#if prefs.latestButton !== 'off'}<span class={['latest', prefs.latestButton]}><ArrowDown /></span>{/if}
      {:else if of === 'panels'}
        <div class="bar"></div>
        <div class={['room', prefs.panelPlace]}>
          {@render lines()}
          <pre style:font-size={panelSize && `${panelSize}px`}>{log.join('\n')}</pre>
        </div>
        <div class="box"></div>
      {:else if of === 'voice'}
        <div class="says">
          <p>Fix the login test and run it again.</p>
          <div class="row"><X /><span class="levels">{#each loud as n, i (i)}<i style:height="{n * 10}%" style:animation-delay="{-0.13 * i}s"></i>{/each}</span><span class="time">0:04</span><span class="ok"><Check />Done</span><span class="go"><ArrowUp /></span></div>
        </div>
      {:else}
        <div class={['note', { off: !prefs.bell }]}>
          <AgentMark agent="claude" />
          <span><b>Claude needs your input</b><small>Run the tests?</small></span>
          {#if prefs.bell}<Bell />{:else}<BellOff />{/if}
        </div>
      {/if}
    </div>
  {/if}
</div>

<style>
  /* Stays in view above what it is about */
  .stick { position: sticky; z-index: 2; top: 0; padding-bottom: 0.6rem; margin-bottom: -0.6rem; background: var(--behind-preview); }
  .preview { position: relative; display: block; width: 100%; height: min(13rem, 34dvh); overflow: hidden; padding: 0; border: 1px solid var(--edge); border-radius: 20px; background: var(--pane); color: var(--text); font-weight: 400; text-align: left; }
  .preview:is(.bell, .voice) { display: grid; align-items: center; height: auto; padding: 1.4rem 1rem; }
  p { margin: 0; }
  small { color: var(--quiet); }

  .talk { display: grid; align-content: start; gap: 0.6em; padding: 0.9rem 1rem; line-height: 1.5; }
  .bubble { justify-self: end; max-width: 85%; padding: 0.4em 0.8em; border: 1px solid var(--bubble-edge); border-radius: 18px 18px 6px 18px; background: var(--bubble); color: var(--bubble-text); }
  .talk code { padding: 0.1em 0.3em; border-radius: 5px; background: var(--well); font-size: 0.88em; }
  .latest, .jump { position: absolute; display: flex; align-items: center; background: var(--raised); box-shadow: var(--shadow); font-size: 0.8rem; animation: pop 0.3s var(--spring); }
  .latest { bottom: 0.7rem; justify-content: center; width: 2.1rem; height: 2.1rem; border-radius: 50%; }
  .latest.right { right: 0.8rem; }
  .latest.left { left: 0.8rem; }
  .latest.center { left: calc(50% - 1.05rem); }
  .jump { gap: 0.35rem; left: 50%; padding: 0.3rem 0.75rem 0.3rem 0.55rem; border-radius: 999px; translate: -50%; white-space: nowrap; }
  .jump.top { top: 0.6rem; }
  .jump.bottom { bottom: 0.8rem; }
  .jump.bottom + .latest.center { bottom: 3.1rem; }
  :is(.latest, .jump) :global(svg) { width: 1rem; height: 1rem; }
  @keyframes pop { from { opacity: 0; scale: 0.7; } }

  .panels { display: flex; flex-direction: column; }
  .bar { flex: none; height: 1.7rem; border-bottom: 1px solid var(--edge); background: linear-gradient(var(--quiet) 0 0) 0.9rem 50% / 5rem 0.35rem no-repeat; }
  .box { flex: none; height: 1.7rem; margin: 0.4rem 0.7rem 0.6rem; border: 1px solid var(--edge); border-radius: 999px; background: var(--solid); }
  .room { display: flex; flex: 1; flex-direction: column; min-height: 0; }
  .room > .lines { flex: 1; min-height: 0; overflow: hidden; }
  pre { flex: none; height: 62%; margin: 0 0.7rem; padding: 0.45rem 0.7rem; overflow: hidden; border: 1px solid var(--edge); border-radius: 12px; background: var(--paper); color: var(--ink); font-family: var(--panel-font); font-size: var(--panel-size); line-height: 1.45; animation: up 0.35s var(--spring); }
  .room.top { flex-direction: column-reverse; }
  .room.top pre { margin-top: 0.5rem; }
  /* Over the prompt box too */
  .room.sheet pre { position: absolute; inset: auto 0 0; height: 66%; margin: 0; padding-top: 1.1rem; border-width: 1px 0 0; border-radius: 18px 18px 0 0; }
  .room.sheet pre::before { content: ''; position: absolute; top: 0.4rem; left: calc(50% - 1.1rem); width: 2.2rem; height: 0.25rem; border-radius: 1rem; background: var(--quiet); opacity: 0.6; }
  @keyframes up { from { opacity: 0; translate: 0 1rem; } }

  .lines { display: grid; align-content: start; gap: 0.5rem; padding: 0.8rem 1rem; }
  .lines :is(b, i) { height: 0.4rem; border-radius: 1rem; background: var(--quiet); opacity: 0.45; }
  .lines b { justify-self: end; width: 45%; height: 1.1rem; border-radius: 0.6rem 0.6rem 0.2rem 0.6rem; background: var(--link); }
  .lines i:last-child { width: 60%; }

  .swipe { position: absolute; inset: 0; display: block; }
  .leaf { position: absolute; inset: 0; animation: drag 1.1s var(--ease, ease-out) both; }
  .finger { position: absolute; top: 55%; left: calc(50% - 1rem); color: var(--link); animation: move 1.1s var(--ease, ease-out) both; }
  .finger :global(svg) { width: 2rem; height: 2rem; }
  .does { position: absolute; bottom: 0.9rem; left: 50%; display: flex; align-items: center; gap: 0.5rem; padding: 0.45rem 0.95rem; border-radius: 999px; background: var(--link); color: var(--on-link); font-weight: 600; translate: -50%; white-space: nowrap; animation: says 0.35s 0.65s var(--spring) both; }
  .does :global(svg) { width: 1.1rem; height: 1.1rem; }
  .off .does { background: var(--well); color: var(--quiet); }
  .left { --x: -5.5rem; }
  .right, .quote { --x: 5.5rem; }
  .up { --y: -3.5rem; }
  .off { --drag: 0; }
  .again { position: absolute; top: 0.7rem; right: 0.8rem; color: var(--quiet); }
  .again :global(svg) { width: 1.05rem; height: 1.05rem; }
  @keyframes move { 0% { opacity: 0; translate: calc(var(--x, 0px) * -0.6) calc(var(--y, 0px) * -0.4); } 20% { opacity: 1; } 70% { opacity: 1; translate: var(--x, 0) var(--y, 0); } 100% { opacity: 0; translate: var(--x, 0) var(--y, 0); } }
  @keyframes drag { 0%, 15% { translate: 0; } 65% { translate: calc(var(--x, 0px) * 0.7 * var(--drag, 1)) calc(var(--y, 0px) * 0.3 * var(--drag, 1)); } 100% { translate: 0; } }
  @keyframes says { from { opacity: 0; scale: 0.8; } }

  .says { display: grid; gap: 0.7rem; padding: 0.8rem 0.7rem 0.6rem 1rem; border: 1px solid var(--edge); border-radius: 22px; background: var(--solid); }
  .says .row { display: flex; align-items: center; gap: 0.6rem; font-size: 0.88rem; }
  .says .row :global(svg) { flex: none; width: 1.15rem; height: 1.15rem; }
  .says .row > :global(svg) { color: var(--quiet); }
  /* For a few seconds: what moves for ever costs the battery, and leaves a screen reader no rest */
  .levels { display: flex; flex: 1; align-items: center; justify-content: flex-end; gap: 2px; min-width: 0; height: 1.5rem; overflow: hidden; }
  .levels i { flex: 0 1 3px; min-width: 2px; border-radius: 2px; background: var(--link); animation: loud 0.9s ease-in-out 5 alternate; }
  @keyframes loud { from { scale: 1 0.35; } }
  .time { color: var(--quiet); font-variant-numeric: tabular-nums; }
  .ok { display: flex; align-items: center; gap: 0.3rem; color: var(--link); font-weight: 600; }
  .go { display: grid; place-items: center; width: 2.1rem; height: 2.1rem; border-radius: 50%; background: var(--link); color: var(--on-link); }

  .note { display: flex; align-items: center; gap: 0.8rem; padding: 0.75rem 1rem; border-radius: 18px; background: var(--raised); box-shadow: var(--shadow); transition: opacity 0.2s, scale 0.3s var(--spring); }
  .note span:nth-child(2) { display: grid; flex: 1; min-width: 0; line-height: 1.35; }
  .note > :global(svg) { width: 1.2rem; height: 1.2rem; color: var(--quiet); }
  .note.off { opacity: 0.45; scale: 0.97; }
  @media (prefers-reduced-motion: reduce) { .preview, .preview :global(*) { animation: none !important; transition: none; } .finger { translate: var(--x, 0) var(--y, 0); } }
</style>
