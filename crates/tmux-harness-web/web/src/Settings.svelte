<!-- The settings, in parts: beside each other where there is room, one after the other on a phone. -->
<script lang="ts">
  import Apps from './Apps.svelte'
  import CloseButton from './CloseButton.svelte'
  import KeysEditor from './KeysEditor.svelte'
  import ProgramIcon from './ProgramIcon.svelte'
  import Select from './Select.svelte'
  import UsageBars from './UsageBars.svelte'
  import { usageNames, usageStyles } from './lib/usage'
  import { ArrowDown, ArrowLeft, ArrowRight, ArrowUpFromLine, Ban, Bell, BellRing, ChevronLeft, ChevronRight, CloudOff, FolderOpen, Gauge, Hand, Keyboard, List, LogOut, MessageSquare, MessageSquarePlus, Minus, Monitor, Moon, Palette, PanelBottom, PanelBottomOpen, PanelTop, Plus, Smartphone, SquareTerminal, Sun, TextQuote, UserRound } from '@lucide/svelte'
  import { tick, untrack } from 'svelte'
  import { offered, withAgent } from './lib/agents'
  import { account } from './lib/account.svelte'
  import { type FontKind, fontKinds, fontNames, fonts, type FontUse, LARGEST_PANEL, ownFont, setFont, setPanelSize, SMALLEST_PANEL } from './lib/fonts.svelte'
  import { native } from './lib/native.svelte'
  import { type SideAction, sideActions, sideNames } from './lib/sides'
  import { offline } from './lib/offline.svelte'
  import { phone } from './lib/layout'
  import { app, type Part } from './lib/menus'
  import { LONGEST } from './lib/photo'
  import { LARGEST, SMALLEST, STEP } from './lib/pinch'
  import { push } from './lib/push.svelte'
  import { everyAgent } from './lib/start.svelte'
  import { latestPlaces, type LatestPlace, type PanelPlace, panelPlaces, prefs, promptPlaces, type PromptPlace, promptBoxes, promptBoxNames, schemes, setAgents, setAnswersFromStart, setCleanPhotos, setLatestButton, setOpenNew, setPanelPlace, setPromptBox, setPromptButton, setScheme, setSide, setSmallPhotos, setSwipe, setTextSize, setTheme, setUsage, themeNames, themes, type SwipeName } from './lib/prefs.svelte'

  /** `part`: the one to begin with. */
  let { part, onclose }: { part?: Part; onclose: () => void } = $props()

  /** What came of a test notification. */
  let tested = $state('')
  /** An account a bit ahead of an even week. */
  const sample = { agentId: 'claude', primaryPercent: 40, weeklyPercent: 68, pace: 8 }
  const light = { system: { icon: Monitor, name: 'System' }, dark: { icon: Moon, name: 'Dark' }, light: { icon: Sun, name: 'Light' } }
  /** A finger can be used here, perhaps beside a mouse. */
  const fingers = matchMedia('(any-pointer: coarse)').matches
  let agents = $derived(offered(everyAgent(), prefs.agents, true))
  let off = $derived(agents.filter((a) => prefs.agents.some((o) => o.id === a.id && o.enabled === false)))
  let sides = $derived([
    { side: 'left' as const, icon: ArrowLeft, title: 'Swipe to the left', value: prefs.swipeLeft },
    { side: 'right' as const, icon: ArrowRight, title: 'Swipe to the right', value: prefs.swipeRight },
  ])
  // What an app does can only be chosen in the app
  const sideOptions = (now: SideAction) => sideActions.filter((a) => a !== 'app' || now === 'app').map((a) => ({ value: a, label: sideNames[a], icon: sideIcons[a] }))
  const sideIcons = { next: ArrowRight, previous: ArrowLeft, list: List, latest: ArrowDown, terminal: SquareTerminal, new: Plus, app: Smartphone, off: Ban }
  const placeNames = { right: 'On the right', center: 'In the middle', left: 'On the left', top: 'At the top', bottom: 'At the bottom', off: 'None' }
  const panelNames = { sheet: 'Sheet over it', tabs: 'Above the prompt', top: 'Below the header' }
  const panelIcons = { sheet: PanelBottomOpen, tabs: PanelBottom, top: PanelTop }
  /** The usual size as a number, to go on from. */
  let panelSize = $derived(fonts.panelSize ?? Math.round((0.82 * 16 * prefs.textSize) / 100))
  let file = $state<HTMLInputElement>()
  let choosing: FontUse = 'chat'
  async function take(event: Event & { currentTarget: HTMLInputElement }) {
    const [font] = event.currentTarget.files ?? []
    event.currentTarget.value = ''
    if (font) await ownFont(choosing, font.name, await font.arrayBuffer())
  }
  const swipes = [
    { name: 'swipeUp', icon: ArrowUpFromLine, title: 'Swipe up for all conversations', text: 'From the prompt box, on a phone.' },
    { name: 'swipeQuote', icon: TextQuote, title: 'Swipe a message to the right to quote it', text: 'Pulled further, it is the swipe to the conversation before.' },
  ] satisfies { name: SwipeName; icon: typeof Hand; title: string; text: string }[]

  /** Each with what is set there now, for the list on a phone. */
  let parts = $derived([
    { key: 'look' as Part, icon: Palette, name: 'Appearance', says: `${themeNames[prefs.theme]}, ${prefs.scheme === 'system' ? 'as the system' : prefs.scheme}, text ${prefs.textSize}%` },
    { key: 'chat' as Part, icon: MessageSquare, name: 'Prompt box', says: promptBoxNames[prefs.promptBox] },
    { key: 'new' as Part, icon: MessageSquarePlus, name: 'New conversations', says: off.length ? `${agents.length - off.length} of ${agents.length} agents offered` : 'All agents offered' },
    { key: 'panels' as Part, icon: PanelBottom, name: 'Panels', says: `${panelNames[prefs.panelPlace]}, ${fontNames[fonts.panels].toLowerCase()}` },
    ...(fingers ? [{ key: 'gestures' as Part, icon: Hand, name: 'Gestures', says: `Swipes: ${sideNames[prefs.swipeLeft].toLowerCase()}, ${sideNames[prefs.swipeRight].toLowerCase()}` }] : []),
    { key: 'usage' as Part, icon: Gauge, name: 'Usage limits', says: usageNames[prefs.usage] },
    { key: 'keys' as Part, icon: Keyboard, name: 'Terminal keys', says: 'The rows below a terminal' },
    { key: 'bell' as Part, icon: Bell, name: 'Notifications', says: prefs.bell ? 'On' : 'Off' },
    { key: 'offline' as Part, icon: CloudOff, name: 'Offline', says: prefs.offline ? 'Recent conversations are kept' : 'Nothing is kept' },
    ...(account.user ? [{ key: 'account' as Part, icon: UserRound, name: 'Account and apps', says: account.user }] : []),
  ])
  /** The open part; on a phone the list comes first. */
  let chosen = $state<Part | undefined>(untrack(() => part))
  let shown = $derived(parts.find((p) => p.key === chosen) ?? (phone.current ? undefined : parts[0]))
  let list = $state<HTMLElement>()
  let page = $state<HTMLElement>()

  async function choose(key: Part) {
    chosen = key
    await tick()
    page?.scrollTo(0, 0)
    if (phone.current) page?.focus()
  }
  /** On a phone back to the list, with the focus on where one was. */
  async function back() {
    const was = chosen
    chosen = undefined
    await tick()
    list?.querySelector<HTMLElement>(`[data-part="${was}"]`)?.focus()
  }
  function walk(event: KeyboardEvent) {
    const by = { ArrowDown: 1, ArrowUp: -1 }[event.key]
    if (!by) return
    event.preventDefault()
    const all = [...list!.querySelectorAll('button')]
    all[(all.indexOf(document.activeElement as HTMLButtonElement) + by + all.length) % all.length]?.focus()
  }
</script>

{#snippet font(use: FontUse, title: string, text: string)}
  <div class="line"><span><b>{title}</b><small>{fonts[use] === 'own' ? fonts.names[use] : text}</small></span>
    <Select
      pill label="Font of {use === 'chat' ? 'conversations' : 'panels'}" value={fonts[use]} options={fontKinds.filter((k) => k !== 'own' || fonts.names[use]).map((k) => ({ value: k, label: fontNames[k] }))}
      more={[{ label: 'Choose a font file', icon: FolderOpen, run: () => { choosing = use; file?.click() } }]} onchange={(to) => setFont(use, to as FontKind)}
    /></div>
{/snippet}
{#snippet toggle(title: string, text: string, on: boolean, change: (on: boolean, box: HTMLInputElement) => void, Icon?: typeof Hand, disabled = false)}
  <label class="line">
    {#if Icon}<Icon />{/if}
    <span><b>{title}</b>{#if text}<small>{text}</small>{/if}</span>
    <input type="checkbox" role="switch" aria-label={title} checked={on} {disabled} onchange={(e) => change(e.currentTarget.checked, e.currentTarget)} />
  </label>
{/snippet}

<dialog
  class="window look" aria-label="Settings" tabindex="-1" {@attach (box) => { box.showModal() }} {onclose}
  oncancel={(e) => { if (phone.current && chosen && !part) { e.preventDefault(); void back() } }}
>
  <div class="head">
    {#if phone.current && shown}<button class="plain icon back" aria-label="All settings" title="All settings" onclick={back}><ChevronLeft /></button>{/if}
    <h2>{phone.current && shown ? shown.name : 'Settings'}</h2>
  </div>
  <div class="both">
    {#if !phone.current || !shown}
      <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
      <nav aria-label="Parts of the settings" bind:this={list} onkeydown={walk}>
        {#each parts as { key, icon: Icon, name, says } (key)}
          <button class="plain" data-part={key} aria-current={shown?.key === key ? 'true' : undefined} onclick={() => choose(key)}>
            <Icon /><span><b>{name}</b>{#if phone.current}<small>{says}</small>{/if}</span>{#if phone.current}<ChevronRight />{/if}
          </button>
        {/each}
        {#if native.options}
          <button class="plain" aria-label="App settings" onclick={() => native.settings()}><Smartphone /><span><b>App settings</b>{#if phone.current}<small>The app's lock, updates and more</small>{/if}</span>{#if phone.current}<ChevronRight />{/if}</button>
        {/if}
      </nav>
    {/if}
    {#if shown}
      <div class="page" role="region" aria-label={shown.name} tabindex="-1" bind:this={page}>
        {#key shown.key}<div class="in">
          {#if !phone.current}<h3 class="title">{shown.name}</h3>{/if}
          {#if shown.key === 'look'}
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
            <div class="card">
              <div class="line" role="group" aria-labelledby="text-size">
                <span><b id="text-size">Text size</b><small>{fingers ? 'Two fingers change it too.' : 'Ctrl and the wheel change it too.'}</small></span>
                <span class="size">
                  <button class="plain icon" aria-label="Smaller text" title="Smaller" disabled={prefs.textSize <= SMALLEST} onclick={() => setTextSize(prefs.textSize - STEP)}><Minus /></button>
                  <button class="plain" title="Back to the usual size" onclick={() => setTextSize(100)}>{prefs.textSize}%</button>
                  <button class="plain icon" aria-label="Larger text" title="Larger" disabled={prefs.textSize >= LARGEST} onclick={() => setTextSize(prefs.textSize + STEP)}><Plus /></button>
                </span>
              </div>
              {@render font('chat', 'Font', 'Code keeps its own.')}
            </div>
            <h4>In a conversation</h4>
            <div class="card">
              {@render toggle('Show long answers from their first line', 'Off: a conversation stays at its end.', prefs.answersFromStart, setAnswersFromStart)}
              <div class="line"><span><b>Button to the latest message</b><small>While you have scrolled up</small></span>
                <Select pill label="Button to the latest message" value={prefs.latestButton} options={latestPlaces.map((p) => ({ value: p, label: placeNames[p] }))} onchange={(to) => setLatestButton(to as LatestPlace)} /></div>
              <div class="line"><span><b>Button to your previous prompt</b><small>And ticks to go through all of them</small></span>
                <Select pill label="Button to your previous prompt" value={prefs.promptButton} options={promptPlaces.map((p) => ({ value: p, label: placeNames[p] }))} onchange={(to) => setPromptButton(to as PromptPlace)} /></div>
            </div>
          {:else if shown.key === 'chat'}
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
            <p class="note">Traditional has the buttons and the agent's settings inside the box, Compact around it.</p>
            <div class="card">
              {@render toggle('Remove place, time and camera from photos', '', prefs.cleanPhotos, setCleanPhotos)}
              {@render toggle('Make large photos smaller', `To ${LONGEST} pixels on the longer side, before they are sent.`, prefs.smallPhotos, setSmallPhotos)}
            </div>
          {:else if shown.key === 'new'}
            <div class="card">{@render toggle('Open a new conversation when it starts', 'Off: it starts in the background, as quick chats do.', prefs.openNew, setOpenNew)}</div>
            {#if agents.length}
              <h4>Agents to choose from</h4>
              <div class="card">
                {#each agents as a (a.id)}
                  {const on = $derived(!off.includes(a))}
                  <label class="line" style:--agent-ink={a.color && `color-mix(in oklab, ${a.color} 70%, var(--text))`}>
                    <ProgramIcon of={a.icon ?? a.kind} /><span><b>{a.label}</b></span>
                    <!-- One has to stay -->
                    <input type="checkbox" role="switch" aria-label={a.label} checked={on} disabled={on && agents.length - off.length < 2} onchange={(e) => setAgents(withAgent(prefs.agents, a.id, e.currentTarget.checked))} />
                  </label>
                {/each}
              </div>
            {/if}
          {:else if shown.key === 'panels'}
            <div class="card">
              <div class="line"><span><b>Place</b><small>Where there is room, a panel is beside the conversation.</small></span>
                <Select pill label="Place of an open panel" value={prefs.panelPlace} options={panelPlaces.map((p) => ({ value: p, label: panelNames[p], icon: panelIcons[p] }))} onchange={(to) => setPanelPlace(to as PanelPlace)} /></div>
              {@render font('panels', 'Font', 'Of logs, diffs and files. A terminal needs a monospace one for its tables.')}
              <div class="line" role="group" aria-labelledby="panel-size">
                <span><b id="panel-size">Text size</b><small>A log is made smaller where its lines would not fit.</small></span>
                <span class="size">
                  <button class="plain icon" aria-label="Smaller text in panels" title="Smaller" disabled={panelSize <= SMALLEST_PANEL} onclick={() => setPanelSize(panelSize - 1)}><Minus /></button>
                  <button class="plain" title="Back to the usual size" onclick={() => setPanelSize(undefined)}>{fonts.panelSize ? `${fonts.panelSize} px` : 'Usual'}</button>
                  <button class="plain icon" aria-label="Larger text in panels" title="Larger" disabled={panelSize >= LARGEST_PANEL} onclick={() => setPanelSize(panelSize + 1)}><Plus /></button>
                </span>
              </div>
            </div>
          {:else if shown.key === 'gestures'}
            <div class="card">
              {#each sides as { side, icon: Icon, title, value } (side)}
                <div class="line"><Icon /><span><b>{title}</b><small>Over a conversation</small></span>
                  <Select pill label={title} {value} options={sideOptions(value)} onchange={(to) => setSide(side, to as SideAction)} /></div>
              {/each}
              {#each swipes as { name, icon, title, text } (name)}{@render toggle(title, text, prefs[name], (on) => setSwipe(name, on), icon)}{/each}
            </div>
          {:else if shown.key === 'usage'}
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
            </fieldset>
            <div class="card">{@render toggle('Numbers beside the bars', '', prefs.usageNumbers, (on) => setUsage(prefs.usage, on), undefined, prefs.usage === 'text')}</div>
          {:else if shown.key === 'keys'}
            <p class="note">The rows below a terminal on a touch screen.</p>
            <KeysEditor />
          {:else if shown.key === 'bell'}
            <div class="card">
              {@render toggle('Ring when an agent needs you or is done', prefs.bell && push.on ? 'Also while this page is closed.' : prefs.bell && native.notes ? 'Also while the app is closed.' : '', prefs.bell, async (_, box) => { await app.bell(); box.checked = prefs.bell })}
              {#if prefs.bell && push.on}
                <div class="line"><span><b>Try it</b>{#if tested}<small role="status">{tested}</small>{/if}</span><button onclick={async (e) => { const button = e.currentTarget; button.disabled = true; tested = await push.test(); button.disabled = false }}><BellRing />Send a test</button></div>
              {/if}
            </div>
            {#if prefs.bell && !push.on && push.problem}<p class="note">{push.problem}</p>{/if}
          {:else if shown.key === 'offline'}
            <div class="card">{@render toggle('Keep recent conversations and their images in this browser', 'To read them without a network.', prefs.offline, (on) => void offline.set(on))}</div>
            <p class="note">Prompts you write meanwhile are always kept, and go out once there is a connection. Signing out deletes all of it.</p>
          {:else}
            <div class="card">
              <div class="line"><span><b>{account.user}</b><small>Signed in</small></span><button onclick={() => void account.signOut()}><LogOut />Sign out</button></div>
            </div>
            <h4>Connected apps</h4>
            <Apps />
          {/if}
        </div>{/key}
      </div>
    {/if}
  </div>
  <input class="sr" type="file" accept=".ttf,.otf,.woff,.woff2" tabindex="-1" aria-label="Font file" bind:this={file} onchange={take} />
  <CloseButton />
</dialog>

<style>
  .look { width: min(52rem, calc(100vw - 2rem)); height: min(40rem, calc(100dvh - 2rem)); overflow: hidden; }
  .look[open] { display: flex; flex-direction: column; }
  .both { display: grid; flex: 1; grid-template-columns: 13.5rem minmax(0, 1fr); gap: 1.5rem; min-height: 0; }
  nav { display: grid; align-content: start; gap: 2px; margin: 0 -0.35rem; padding: 0.15rem 0.35rem; overflow-y: auto; overscroll-behavior: contain; }
  nav button { justify-content: flex-start; gap: 0.75rem; min-height: 2.6rem; padding: 0.4rem 0.75rem; border-radius: 12px; color: var(--quiet); text-align: left; }
  nav b { font-weight: 550; }
  nav button[aria-current] { background: color-mix(in oklab, var(--link) 16%, transparent); color: var(--text); }
  nav button[aria-current] > :global(svg) { color: var(--link); }
  /* Its scrollbar ends before the round corners, and stands off the edge */
  .page { min-height: 0; margin: 0 -0.9rem 0 -0.35rem; padding: 0.15rem 0.9rem 0.5rem 0.35rem; overflow-y: auto; overscroll-behavior: contain; outline: none; }
  .in { display: grid; gap: 1.1rem; animation: come 0.22s var(--glide); }
  @keyframes come { from { opacity: 0; translate: var(--from, 0) 0.4rem; } }
  .title { margin: 0; font-size: 1.05rem; line-height: 2.4rem; }
  h4 { margin: 0.5rem 0 -0.5rem; color: var(--quiet); font-size: 0.93rem; font-weight: 600; }
  /* What belongs together, a line each */
  .card { border-radius: 16px; background: var(--well); }
  .line { display: flex; align-items: center; gap: 0.9rem; min-height: 3.5rem; padding: 0.6rem 1rem; }
  .line + .line { border-top: 1px solid var(--edge); }
  .line > :global(svg) { width: 1.25rem; height: 1.25rem; color: var(--quiet); }
  .line > span:first-of-type { display: grid; flex: 1; gap: 0.1rem; min-width: 0; line-height: 1.35; }
  .line b { font-weight: 550; overflow-wrap: anywhere; }
  .line button { flex: none; }
  .line:has(:disabled) { opacity: 0.5; }
  small, .note { color: var(--quiet); font-size: 0.9rem; font-weight: 400; }
  .note { margin: 0; }
  /* On a phone: the list, then the part, each over the whole width */
  :global(:root[data-phone]) .look { height: 88dvh; }
  :global(:root[data-phone]) .both { grid-template-columns: minmax(0, 1fr); }
  :global(:root[data-phone]) nav { gap: 0; margin: 0; padding: 0; border-radius: 16px; background: var(--well); align-self: start; max-height: 100%; }
  :global(:root[data-phone]) nav button { min-height: 3.7rem; padding: 0.5rem 1rem; border-radius: 0; color: var(--text); }
  :global(:root[data-phone]) nav button + button { border-top: 1px solid var(--edge); }
  :global(:root[data-phone]) nav button:focus-visible { border-radius: 16px; outline-offset: -3px; }
  :global(:root[data-phone]) nav span { display: grid; flex: 1; min-width: 0; line-height: 1.35; }
  :global(:root[data-phone]) nav small { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  :global(:root[data-phone]) nav button > :global(svg) { width: 1.25rem; height: 1.25rem; color: var(--link); }
  :global(:root[data-phone]) nav button > :global(svg:last-child) { width: 1.1rem; color: var(--quiet); }
  :global(:root[data-phone]) .in { --from: 1.5rem; }
  .back { margin-left: -0.6rem; }
  @media (prefers-reduced-motion: reduce) { .in { animation: none; } }
  fieldset { margin: 0; padding: 0; border: 0; }
  .sr, input[type='radio'] { position: absolute; width: 1px; height: 1px; min-height: 0; margin: 0; overflow: hidden; opacity: 0; clip-path: inset(50%); }
  label { position: relative; cursor: pointer; }
  .schemes { display: flex; gap: 0.25rem; padding: 0.25rem; border-radius: 14px; background: var(--well); }
  .schemes label { display: flex; flex: 1; align-items: center; justify-content: center; gap: 0.5rem; min-height: 2.75rem; border-radius: 11px; color: var(--quiet); transition: background 0.15s; }
  .schemes label:has(:checked) { background: var(--raised); color: var(--text); font-weight: 650; }
  .size { display: flex; flex: none; align-items: center; }
  .size button:nth-child(2) { min-width: 4.5rem; justify-content: center; font-variant-numeric: tabular-nums; }
  .styles { display: grid; grid-template-columns: repeat(auto-fill, minmax(11.5rem, 1fr)); gap: 0.5rem; }
  .styles label { display: grid; gap: 0.2rem; padding: 0.5rem 0.75rem; border: 2px solid var(--edge); border-radius: 14px; }
  .styles label:has(:checked) { border-color: var(--link); font-weight: 650; }
  .drawn { position: relative; display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; align-content: center; gap: 0.3rem; height: 3rem; margin: 0.15rem 0 0.25rem; }
  .drawn :is(i, b, u) { display: block; border-radius: 1rem; }
  .drawn i { opacity: 0.65; z-index: 1; width: 0.7rem; height: 0.7rem; border-radius: 50%; background: var(--quiet); }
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
  .themes { display: grid; grid-template-columns: repeat(auto-fill, minmax(8.5rem, 1fr)); gap: 0.75rem; }
  .themes label { display: grid; gap: 0.35rem; padding: 0.35rem 0.35rem 0.5rem; border: 2px solid transparent; border-radius: 16px; text-align: center; }
  .themes label:hover { background: color-mix(in oklab, var(--quiet) 11%, transparent); }
  .themes label:has(:checked) { border-color: var(--link); font-weight: 650; }
  label:has(:focus-visible) { outline: 2px solid var(--link); outline-offset: 2px; }
  .sample { display: grid; grid-template-columns: 2.2rem 1fr; height: 5.5rem; overflow: hidden; border: 1px solid var(--edge); border-radius: 11px; background: var(--ground); }
  .side { display: grid; align-content: start; gap: 0.3rem; padding: 0.45rem 0.35rem; background: var(--side); }
  .main { display: grid; align-content: start; gap: 0.3rem; padding: 0.45rem 0.5rem; background: var(--pane); }
  .sample :is(i, b, u) { display: block; height: 0.3rem; border-radius: 1rem; }
  .sample i { background: var(--quiet); opacity: 0.65; }
  .side i:first-child { background: var(--link); opacity: 1; }
  .main i:last-of-type { width: 65%; }
  .sample b { justify-self: end; width: 60%; height: 0.9rem; border-radius: 0.45rem 0.45rem 0.15rem 0.45rem; background: var(--bubble); }
  .term { display: flex; gap: 0.25rem; margin-top: 0.1rem; padding: 0.35rem; border-radius: 0.4rem; background: var(--paper); }
  .sample u { flex: 1; background: var(--c1); }
  .sample u:nth-child(2) { background: var(--c2); }
  .sample u:nth-child(3) { background: var(--c3); }
  .sample u:nth-child(4) { background: var(--c4); }
</style>
