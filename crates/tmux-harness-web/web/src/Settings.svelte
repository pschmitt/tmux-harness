<script lang="ts">
  import Apps from './Apps.svelte'
  import CloseButton from './CloseButton.svelte'
  import KeysEditor from './KeysEditor.svelte'
  import UsageBars from './UsageBars.svelte'
  import { usageNames, usageStyles } from './lib/usage'
  import { LogOut, Minus, Monitor, Moon, Plus, Smartphone, Sun, BellRing, Check } from '@lucide/svelte'
  import { account } from './lib/account.svelte'
  import { native } from './lib/native.svelte'
  import { offline } from './lib/offline.svelte'
  import { app } from './lib/menus'
  import { LARGEST, SMALLEST, STEP } from './lib/pinch'
  import { push } from './lib/push.svelte'
  import { prefs, promptBoxes, promptBoxNames, schemes, setPromptBox, setScheme, setSwipeQuote, setTextSize, setTheme, setUsage, themeNames, themes } from './lib/prefs.svelte'

  let { onclose }: { onclose: () => void } = $props()

  /** What came of a test notification. */
  let tested = $state('')
  /** An account a bit ahead of an even week. */
  const sample = { agentId: 'claude', primaryPercent: 40, weeklyPercent: 68, pace: 8 }
  const light = { system: { icon: Monitor, name: 'System' }, dark: { icon: Moon, name: 'Dark' }, light: { icon: Sun, name: 'Light' } }
</script>

<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_noninteractive_element_interactions -->
<dialog class="window look" aria-labelledby="look" {@attach (box) => box.showModal()} {onclose}>
  <div class="head"><h2 id="look">Settings</h2></div>
  <div class="all">
    <h3>Appearance</h3>
    <fieldset class="schemes">
      <legend class="sr">Light or dark</legend>
      {#each schemes as s (s)}
        {const Icon = $derived(light[s].icon)}
        <label><input type="radio" name="scheme" checked={prefs.scheme === s} onchange={() => setScheme(s)} /><Icon />{light[s].name}</label>
      {/each}
    </fieldset>
    <fieldset class="themes">
      <legend class="sr">Theme</legend>
      {#each themes as t (t)}
        <label>
          <input type="radio" name="theme" checked={prefs.theme === t} onchange={() => setTheme(t)} />
          <!-- In that theme's own colours -->
          <span class="sample" data-theme={t} aria-hidden="true">
            <span class="side"><i></i><i></i><i></i></span>
            <span class="main"><b></b><i></i><i></i><span class="term"><u></u><u></u><u></u><u></u></span></span>
          </span>
          {themeNames[t]}
        </label>
      {/each}
    </fieldset>
    <h3 id="text-size">Text size</h3>
    <div class="account" role="group" aria-labelledby="text-size">
      <span>Two fingers change it too</span>
      <span class="size">
        <button class="plain icon" aria-label="Smaller text" title="Smaller" disabled={prefs.textSize <= SMALLEST} onclick={() => setTextSize(prefs.textSize - STEP)}><Minus /></button>
        <button class="plain" title="Back to the usual size" onclick={() => setTextSize(100)}>{prefs.textSize}%</button>
        <button class="plain icon" aria-label="Larger text" title="Larger" disabled={prefs.textSize >= LARGEST} onclick={() => setTextSize(prefs.textSize + STEP)}><Plus /></button>
      </span>
    </div>
    <h3>Prompt box</h3>
    <fieldset class="styles">
      <legend class="sr">Layout of the prompt box</legend>
      {#each promptBoxes as p (p)}
        <label>
          <input type="radio" name="prompt-box" checked={prefs.promptBox === p} onchange={() => setPromptBox(p)} />
          <span class={['drawn', p]} aria-hidden="true"><i></i><b></b><i></i>{#if p === 'compact'}<u></u>{/if}</span>
          {promptBoxNames[p]}
        </label>
      {/each}
    </fieldset>
    <label class="check"><input type="checkbox" checked={prefs.swipeQuote} onchange={(e) => setSwipeQuote(e.currentTarget.checked)} />Swipe a message to the right to quote it</label>
    <h3>Usage limits</h3>
    <fieldset class="usage">
      <legend class="sr">How they are shown in the list</legend>
      <div class="styles">
        {#each usageStyles as s (s)}
          <label>
            <input type="radio" name="usage" checked={prefs.usage === s} onchange={() => setUsage(s, prefs.usageNumbers)} />
            <span class="shown" aria-hidden="true">{#if s === 'text'}5h 40% · wk 68%{:else}<UsageBars usage={sample} style={s} numbers={prefs.usageNumbers} />{/if}</span>
            {usageNames[s]}
          </label>
        {/each}
      </div>
      <label class="check"><input type="checkbox" checked={prefs.usageNumbers} disabled={prefs.usage === 'text'} onchange={(e) => setUsage(prefs.usage, e.currentTarget.checked)} />Numbers beside the bars</label>
    </fieldset>
    <h3>Terminal keys on a touch screen</h3>
    <KeysEditor />
    <h3>Notifications</h3>
    <label class="check"><input type="checkbox" checked={prefs.bell} onchange={async (e) => { const box = e.currentTarget; await app.bell(); box.checked = prefs.bell }} />Ring when an agent needs you or is done</label>
    {#if prefs.bell && push.on}
      <div class="account"><span>They also come while this page is closed.</span><button class="plain" onclick={async (e) => { const button = e.currentTarget; button.disabled = true; tested = await push.test(); button.disabled = false }}><BellRing />Send a test</button></div>
      {#if tested}<p class="note" role="status">{tested}</p>{/if}
    {:else if prefs.bell && push.problem}<p class="note">{push.problem}</p>
    {:else if native.notes}<p class="note">They also come while the app is closed.</p>{/if}
    {#if native.options}
      <div class="account"><span>Notifications, the app's lock and more</span><button class="plain" onclick={() => native.settings()}><Smartphone />App settings</button></div>
    {/if}
    <h3>Without a network</h3>
    <label class="check"><input type="checkbox" checked={prefs.offline} onchange={(e) => void offline.set(e.currentTarget.checked)} />Keep recent conversations and their images in this browser</label>
    <p class="note">Prompts you write meanwhile are always kept, and go out once there is a connection. Signing out deletes all of it.</p>
    {#if account.user}
      <h3>Connected apps</h3>
      <Apps />
      <h3>Account</h3>
      <div class="account"><span>Signed in as {account.user}</span><button class="plain" onclick={() => void account.signOut()}><LogOut />Sign out</button></div>
    {/if}
    <div class="actions"><button onclick={(e) => e.currentTarget.closest('dialog')!.close()}><Check />Done</button></div>
  </div>
  <CloseButton />
</dialog>

<style>
  .look { width: min(34rem, calc(100vw - 2rem)); overflow: hidden; }
  .look[open] { display: flex; flex-direction: column; }
  /* Its scrollbar ends before the round corners, and stands off the edge */
  .all { min-height: 0; margin: 0 -0.9rem 0 -1.25rem; padding: 0.15rem 0.9rem 0.15rem 1.25rem; overflow-y: auto; overscroll-behavior: contain; outline: none; }
  fieldset { margin: 0; padding: 0; border: 0; }
  .sr, input[type='radio'] { position: absolute; width: 1px; height: 1px; min-height: 0; margin: 0; overflow: hidden; opacity: 0; clip-path: inset(50%); }
  label { position: relative; cursor: pointer; }
  .schemes { display: flex; gap: 0.25rem; padding: 0.25rem; border-radius: 14px; background: var(--well); }
  .schemes label { display: flex; flex: 1; align-items: center; justify-content: center; gap: 0.5rem; min-height: 2.75rem; border-radius: 11px; color: var(--quiet); transition: background 0.15s; }
  .schemes label:has(:checked) { background: var(--raised); color: var(--text); font-weight: 650; }
  h3 { margin: 1.5rem 0 0.6rem; color: var(--quiet); font-size: 0.93rem; font-weight: 600; }
  .all > h3:first-child { margin-top: 0; }
  .note { margin: 0; color: var(--quiet); font-size: 0.93rem; }
  .account { display: flex; align-items: center; justify-content: space-between; gap: 1rem; min-height: 2.75rem; }
  .account button { flex: none; }
  .size { display: flex; flex: none; align-items: center; }
  .size button:nth-child(2) { min-width: 4.5rem; justify-content: center; font-variant-numeric: tabular-nums; }
  .styles { display: grid; grid-template-columns: repeat(auto-fill, minmax(11.5rem, 1fr)); gap: 0.5rem; }
  .styles label { display: grid; gap: 0.2rem; padding: 0.5rem 0.75rem; border: 2px solid var(--edge); border-radius: 14px; }
  .styles label:has(:checked) { border-color: var(--link); font-weight: 650; }
  .drawn { position: relative; display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; align-content: center; gap: 0.3rem; height: 3rem; margin: 0.15rem 0 0.25rem; }
  .drawn i { z-index: 1; width: 0.7rem; height: 0.7rem; border-radius: 50%; background: var(--quiet); }
  .drawn i:last-of-type { background: var(--link); }
  .drawn b { z-index: 1; height: 0.25rem; background: var(--quiet); opacity: 0.6; }
  .drawn::before { content: ''; position: absolute; inset: 0; border: 1px solid var(--edge); border-radius: 9px; background: var(--well); }
  .traditional { padding: 0 0.5rem; }
  .traditional b { order: -1; flex: 0 0 55%; margin: 0 45% 0.35rem 0; }
  .compact { align-content: flex-start; padding: 0.3rem 0.5rem; }
  .compact b { flex: 1; margin-right: 30%; }
  .compact::before { inset: 0 0 auto; height: 1.3rem; border-radius: 1rem; }
  .compact u { flex: 0 0 45%; height: 0.2rem; margin: 0.55rem 55% 0 0; background: var(--quiet); opacity: 0.6; }
  .shown { display: flex; align-items: center; min-height: 1.7rem; color: var(--quiet); font-size: 0.88rem; font-weight: 400; }
  .check { display: flex; align-items: center; gap: 0.6rem; min-height: 2.75rem; }
  .check:has(:disabled) { opacity: 0.5; }
  .check input { width: 1.15rem; height: 1.15rem; margin: 0; }
  .themes { display: grid; grid-template-columns: repeat(auto-fill, minmax(8.5rem, 1fr)); gap: 0.75rem; margin-top: 1rem; }
  .themes label { display: grid; gap: 0.35rem; padding: 0.35rem 0.35rem 0.5rem; border: 2px solid transparent; border-radius: 16px; text-align: center; }
  .themes label:hover { background: color-mix(in oklab, var(--quiet) 11%, transparent); }
  .themes label:has(:checked) { border-color: var(--link); font-weight: 650; }
  label:has(:focus-visible) { outline: 2px solid var(--link); outline-offset: 2px; }
  .sample { display: grid; grid-template-columns: 2.2rem 1fr; height: 5.5rem; overflow: hidden; border: 1px solid var(--edge); border-radius: 11px; background: var(--ground); }
  .side { display: grid; align-content: start; gap: 0.3rem; padding: 0.45rem 0.35rem; background: var(--side); }
  .main { display: grid; align-content: start; gap: 0.3rem; padding: 0.45rem 0.5rem; background: var(--pane); }
  i, b, u { display: block; height: 0.3rem; border-radius: 1rem; }
  i { background: var(--quiet); opacity: 0.65; }
  .side i:first-child { background: var(--link); opacity: 1; }
  .main i:last-of-type { width: 65%; }
  b { justify-self: end; width: 60%; height: 0.9rem; border-radius: 0.45rem 0.45rem 0.15rem 0.45rem; background: var(--bubble); }
  .term { display: flex; gap: 0.25rem; margin-top: 0.1rem; padding: 0.35rem; border-radius: 0.4rem; background: var(--paper); }
  u { flex: 1; background: var(--c1); }
  u:nth-child(2) { background: var(--c2); }
  u:nth-child(3) { background: var(--c3); }
  u:nth-child(4) { background: var(--c4); }
</style>
