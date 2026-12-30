<!-- The settings, in parts, in the look of Android's own: beside each other where there is room; on a phone a page for the list and one for each part. -->
<script lang="ts">
  import Apps from './Apps.svelte'
  import CloseButton from './CloseButton.svelte'
  import KeysEditor from './KeysEditor.svelte'
  import AgentMark from './AgentMark.svelte'
  import RangeField from './RangeField.svelte'
  import Select from './Select.svelte'
  import SettingsPreview, { type Swiped } from './SettingsPreview.svelte'
  import UsageBars from './UsageBars.svelte'
  import { usageNames, usageStyles } from './lib/usage'
  import { ALargeSmall, AlignHorizontalJustifyCenter, AlignHorizontalJustifyEnd, AlignHorizontalJustifyStart, AlignVerticalJustifyEnd, AlignVerticalJustifyStart, ArrowDown, ArrowDownToLine, ArrowLeft, ArrowRight, ArrowUp, ArrowUpFromLine, ArrowUpToLine, AudioLines, Ban, Bell, BellRing, CloudOff, CornerLeftUp, Download, FolderOpen, Gauge, Globe, Hand, HardDriveDownload, Hash, ImageDown, Keyboard, Languages, List, LogOut, MapPinOff, MessageSquare, MessageSquarePlus, Mic, Monitor, Moon, Palette, PanelBottom, PanelBottomOpen, PanelTop, Pause, Plus, Send, Server, Shuffle, Smartphone, Sparkles, SpellCheck, SquareArrowOutUpRight, SquareTerminal, Sun, TextQuote, Type, UserRound } from '@lucide/svelte'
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
  import { allOf, languageBase, languageName, languagesOf, onPhone, placeOf, sameLanguage, usualLanguages } from './lib/speech'
  import { deviceHears, serverHears } from './lib/dictation.svelte'
  import { everyAgent } from './lib/start.svelte'
  import { latestPlaces, type LatestPlace, type PanelPlace, panelPlaces, prefs, promptPlaces, type PromptPlace, promptBoxes, promptBoxNames, schemes, setAgents, setAnswersFromStart, setCleanPhotos, setLatestButton, setOpenNew, setPanelPlace, setPromptBox, setPromptButton, setScheme, setSide, setSmallPhotos, setSwipe, setTextSize, setTheme, setVoice, setVoiceLanguages, setVoiceWhere, setUsage, themeNames, themes, type SwipeName, type VoiceWhere } from './lib/prefs.svelte'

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
    { side: 'left' as const, icon: ArrowLeft, title: 'Swipe left', value: prefs.swipeLeft },
    { side: 'right' as const, icon: ArrowRight, title: 'Swipe right', value: prefs.swipeRight },
  ])
  // What an app does can only be chosen in the app
  const sideOptions = (now: SideAction) => sideActions.filter((a) => a !== 'app' || now === 'app').map((a) => ({ value: a, label: sideNames[a], icon: sideIcons[a] }))
  const sideIcons = { next: ArrowRight, previous: ArrowLeft, list: List, latest: ArrowDown, terminal: SquareTerminal, new: Plus, app: Smartphone, off: Ban }
  const placeNames = { right: 'Right', center: 'Center', left: 'Left', top: 'Top', bottom: 'Bottom', off: 'Hidden' }
  const placeIcons = { right: AlignHorizontalJustifyEnd, center: AlignHorizontalJustifyCenter, left: AlignHorizontalJustifyStart, top: AlignVerticalJustifyStart, bottom: AlignVerticalJustifyEnd, off: Ban }
  const panelNames = { sheet: 'Bottom sheet', tabs: 'Above the prompt', top: 'Below the header' }
  const panelIcons = { sheet: PanelBottomOpen, tabs: PanelBottom, top: PanelTop }
  /** The default size as a number, to go on from. */
  let panelSize = $derived(fonts.panelSize ?? Math.round((0.82 * 16 * prefs.textSize) / 100))
  let file = $state<HTMLInputElement>()
  let choosing: FontUse = 'chat'
  async function take(event: Event & { currentTarget: HTMLInputElement }) {
    const [font] = event.currentTarget.files ?? []
    event.currentTarget.value = ''
    if (font) await ownFont(choosing, font.name, await font.arrayBuffer())
  }
  const swipes = [
    { name: 'swipeUp', icon: ArrowUpFromLine, title: 'Swipe up for all conversations', text: 'From the prompt box, on phones' },
    { name: 'swipeQuote', icon: TextQuote, title: 'Swipe a message right to quote', text: 'Swipe further for the regular swipe action' },
  ] satisfies { name: SwipeName; icon: typeof Hand; title: string; text: string }[]

  /** Of the sliders, while they are moved. */
  let slid = $state<{ text?: number; panels?: number }>({})
  /** The swipe that was set last, for the preview. */
  let last = $state<{ name: 'left' | 'right' | SwipeName; n: number }>({ name: 'left', n: 0 })
  const plays = (name: 'left' | 'right' | SwipeName) => (last = { name, n: last.n + 1 })
  let swiped = $derived.by((): Swiped => {
    if (last.name === 'swipeUp') return { way: 'up', name: prefs.swipeUp ? 'All conversations' : 'Off', icon: prefs.swipeUp ? List : Ban, off: !prefs.swipeUp }
    if (last.name === 'swipeQuote') return { way: 'quote', name: prefs.swipeQuote ? 'Quote' : 'Off', icon: prefs.swipeQuote ? TextQuote : Ban, off: !prefs.swipeQuote }
    const does = last.name === 'left' ? prefs.swipeLeft : prefs.swipeRight
    return { way: last.name, name: sideNames[does], icon: sideIcons[does], off: does === 'off' }
  })

  /** This browser, or the app, can write down speech at all. */
  let hears = $derived(deviceHears())
  /** Our server is a choice, or was one when it was chosen. */
  let served = $derived(serverHears() || prefs.voiceWhere !== 'here')
  let ears = $derived([
    { value: 'here', label: native.on ? 'This phone' : 'This browser', icon: native.on ? Smartphone : Globe },
    { value: 'server', label: 'Your server', icon: Server },
    { value: 'auto', label: 'Automatic', icon: Shuffle },
  ])
  let earSays = $derived({
    here: hears ? '' : 'Not supported',
    server: 'Audio is sent only to your server',
    auto: hears ? `Uses this ${native.on ? 'phone' : 'browser'} if your server isn't available` : '',
  }[prefs.voiceWhere])
  let tongues = $derived(prefs.voiceLanguages.length ? prefs.voiceLanguages : languagesOf(navigator.languages))
  let allTongues = $derived([...new Set([...prefs.voiceLanguages, ...allOf(native.tongues), ...usualLanguages])].map((tag) => ({ value: tag, label: languageName(tag) })).sort((a, b) => a.label.localeCompare(b.label)))
  let here = $derived(native.tongues && onPhone(native.tongues) ? tongues.map((tag) => ({ tag, ...placeOf(native.tongues!, tag, prefs.voiceOwn) })) : undefined)
  const placeSays = { there: 'Downloaded', coming: 'Downloading…', can: 'Not downloaded', none: 'Not supported' }
  $effect(() => { if (shown?.key === 'voice') native.askTongues(tongues) })

  /** Each with what is set there now, for the list on a phone. */
  let parts = $derived([
    ...(account.user ? [{ key: 'account' as Part, hue: 255, icon: UserRound, name: 'Account and apps', says: account.user }] : []),
    { key: 'look' as Part, hue: 300, icon: Palette, name: 'Appearance', says: `${themeNames[prefs.theme]}, ${prefs.scheme === 'system' ? 'system default' : prefs.scheme}, text size ${prefs.textSize}%` },
    { key: 'chat' as Part, hue: 230, icon: MessageSquare, name: 'Prompt box', says: promptBoxNames[prefs.promptBox] },
    { key: 'voice' as Part, hue: 330, icon: Mic, name: 'Voice typing', says: !hears && !served ? 'Not supported' : prefs.voice ? tongues.map(languageBase).join(', ') : 'Off' },
    { key: 'new' as Part, hue: 150, icon: MessageSquarePlus, name: 'New conversations', says: off.length ? `${agents.length - off.length} of ${agents.length} agents enabled` : 'All agents enabled' },
    { key: 'panels' as Part, hue: 185, icon: PanelBottom, name: 'Panels', says: `${panelNames[prefs.panelPlace]}, ${fontNames[fonts.panels].toLowerCase()}` },
    ...(fingers ? [{ key: 'gestures' as Part, hue: 60, icon: Hand, name: 'Gestures', says: `Left: ${sideNames[prefs.swipeLeft].toLowerCase()}, right: ${sideNames[prefs.swipeRight].toLowerCase()}` }] : []),
    { key: 'usage' as Part, hue: 95, icon: Gauge, name: 'Usage limits', says: usageNames[prefs.usage] },
    { key: 'keys' as Part, hue: 265, icon: Keyboard, name: 'Terminal keys', says: 'Extra keys below the terminal' },
    { key: 'bell' as Part, hue: 25, icon: Bell, name: 'Notifications', says: prefs.bell ? 'On' : 'Off' },
    { key: 'offline' as Part, hue: 205, icon: CloudOff, name: 'Offline', says: prefs.offline ? 'Recent conversations saved' : 'Off' },
  ])
  /** What belongs together, as tiles that touch. */
  const groups: Part[][] = [['account'], ['look', 'chat', 'voice', 'new', 'panels', 'gestures'], ['usage', 'keys'], ['bell', 'offline']]
  let together = $derived(groups.map((keys) => parts.filter((p) => keys.includes(p.key))).filter((g) => g.length))
  /** The open part; on a phone the list comes first. */
  let chosen = $state<Part | undefined>(untrack(() => part))
  let shown = $derived(parts.find((p) => p.key === chosen) ?? (phone.current ? undefined : parts.find((p) => p.key === 'look')))
  /** It was opened for this part, from elsewhere: Back leaves. */
  let direct = $derived(!!part && chosen === part)
  let list = $state<HTMLElement>()
  let page = $state<HTMLElement>()

  let box = $state<HTMLDialogElement>()
  /** On a phone all of it scrolls: the large title goes, and a small one comes into the bar. */
  let scroller = $state<HTMLElement>()
  let away = $state(false)
  /** Where the list was, and whether one comes back to it. */
  let listAt = 0
  let returned = $state(false)

  async function choose(key: Part) {
    if (!chosen) listAt = scroller?.scrollTop ?? 0
    chosen = key
    await tick()
    page?.scrollTo(0, 0)
    scroller?.scrollTo(0, 0)
    if (phone.current) page?.focus({ preventScroll: true })
  }
  /** On a phone back to the list, with the focus on where one was. */
  async function back() {
    if (!shown || direct) return box?.close()
    const was = chosen
    returned = true
    chosen = undefined
    await tick()
    scroller?.scrollTo(0, listAt)
    list?.querySelector<HTMLElement>(`[data-part="${was}"]`)?.focus({ preventScroll: true })
  }
  function walk(event: KeyboardEvent) {
    const by = { ArrowDown: 1, ArrowUp: -1 }[event.key]
    if (!by) return
    event.preventDefault()
    const all = [...list!.querySelectorAll('button')]
    all[(all.indexOf(document.activeElement as HTMLButtonElement) + by + all.length) % all.length]?.focus()
  }
</script>

{#snippet badge(Icon: typeof Hand, hue: number)}<span class="badge" style:--tone={hue}><Icon /></span>{/snippet}
{#snippet font(use: FontUse, title: string, text: string)}
  <div class="line"><Type /><span><b>{title}</b><small>{fonts[use] === 'own' ? fonts.names[use] : text}</small></span>
    <Select
      pill label="Font of {use === 'chat' ? 'conversations' : 'panels'}" value={fonts[use]} options={fontKinds.filter((k) => k !== 'own' || fonts.names[use]).map((k) => ({ value: k, label: fontNames[k] }))}
      more={[{ label: 'Choose a font file', icon: FolderOpen, run: () => { choosing = use; file?.click() } }]} onchange={(to) => setFont(use, to as FontKind)}
    /></div>
{/snippet}
{#snippet names()}{@render toggle('Improve spelling of names', 'Sends file, tool and folder names', prefs.voiceNames, (on) => setVoice('voiceNames', on), SpellCheck)}{/snippet}
{#snippet toggle(title: string, text: string, on: boolean, change: (on: boolean, box: HTMLInputElement) => void, Icon?: typeof Hand, disabled = false)}
  <label class="line">
    {#if Icon}<Icon />{/if}
    <span><b>{title}</b>{#if text}<small>{text}</small>{/if}</span>
    <input type="checkbox" role="switch" aria-label={title} checked={on} {disabled} onchange={(e) => change(e.currentTarget.checked, e.currentTarget)} />
  </label>
{/snippet}

<dialog
  class="window look" aria-label="Settings" tabindex="-1" bind:this={box} {@attach (box) => { box.showModal() }} {onclose}
  oncancel={(e) => { if (phone.current && shown && !direct) { e.preventDefault(); void back() } }}
>
  {#if phone.current}
    <div class={['bar', { away }]}>
      <button class="back" aria-label={shown && !direct ? 'All settings' : 'Close'} title="Back" onclick={back}><ArrowLeft /></button>
      <span aria-hidden="true">{shown?.name ?? 'Settings'}</span>
    </div>
  {:else}
    <div class="head"><h2>Settings</h2></div>
  {/if}
  <div class="both" bind:this={scroller} onscroll={(e) => (away = phone.current && e.currentTarget.scrollTop > 44)}>
    {#if phone.current}{#key shown?.key}<h2 class={['large', { returned: !shown && returned }]}>{shown?.name ?? 'Settings'}</h2>{/key}{/if}
    {#if !phone.current || !shown}
      <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
      <nav class={{ returned }} aria-label="Settings sections" bind:this={list} onkeydown={walk}>
        {#each together as group, n (group[0]!.key)}
          <div class="card">
            {#each group as { key, icon, hue, name, says } (key)}
              <button class="plain" data-part={key} aria-current={shown?.key === key ? 'true' : undefined} onclick={() => choose(key)}>
                {@render badge(icon, hue)}<span><b>{name}</b>{#if phone.current}<small>{says}</small>{/if}</span>
              </button>
            {/each}
            {#if native.options && n === together.length - 1}
              <button class="plain" aria-label="App settings" onclick={() => native.settings()}>{@render badge(Smartphone, 140)}<span><b>App settings</b>{#if phone.current}<small>App lock, updates and more</small>{/if}</span></button>
            {/if}
          </div>
        {/each}
      </nav>
    {/if}
    {#if shown}
      <div class="page" role="region" aria-label={shown.name} tabindex="-1" bind:this={page}>
        {#key shown.key}<div class="in">
          {#if !phone.current}<h3 class="title">{shown.name}</h3>{/if}
          {#if shown.key === 'look' || shown.key === 'panels' || shown.key === 'gestures' || shown.key === 'bell' || (shown.key === 'voice' && (hears || served) && prefs.voice)}
            <SettingsPreview of={shown.key} textSize={slid.text} panelSize={slid.panels} {swiped} again={last.n} />
          {/if}
          {#if shown.key === 'look'}
            <fieldset class="schemes">
              <legend class="sr">Color scheme</legend>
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
              <RangeField
                icon={ALargeSmall} label="Text size" hint={fingers ? 'You can also pinch to zoom' : 'You can also use Ctrl and the mouse wheel'} less="Smaller text" more="Larger text"
                value={prefs.textSize} min={SMALLEST} max={LARGEST} step={STEP} says={(n) => `${n}%`} onslide={(n) => (slid.text = n)} onchange={setTextSize} onreset={() => setTextSize(100)}
              />
              {@render font('chat', 'Font', 'Does not affect code blocks')}
            </div>
            <h4>Conversation</h4>
            <div class="card">
              {@render toggle('Start at the top of long answers', 'When off, the view stays at the bottom', prefs.answersFromStart, setAnswersFromStart, ArrowUpToLine)}
              <div class="line"><ArrowDownToLine /><span><b>Jump to latest button</b><small>Shown when you scroll up</small></span>
                <Select pill label="Jump to latest button" value={prefs.latestButton} options={latestPlaces.map((p) => ({ value: p, label: placeNames[p], icon: placeIcons[p] }))} onchange={(to) => setLatestButton(to as LatestPlace)} /></div>
              <div class="line"><CornerLeftUp /><span><b>Previous prompt button</b><small>Includes markers for all your prompts</small></span>
                <Select pill label="Previous prompt button" value={prefs.promptButton} options={promptPlaces.map((p) => ({ value: p, label: placeNames[p], icon: placeIcons[p] }))} onchange={(to) => setPromptButton(to as PromptPlace)} /></div>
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
            <p class="note">Traditional shows the buttons and agent settings inside the box, Compact shows them around it.</p>
            <div class="card">
              {@render toggle('Remove photo metadata', 'Location, date and camera details', prefs.cleanPhotos, setCleanPhotos, MapPinOff)}
              {@render toggle('Resize large photos', `To ${LONGEST} px on the longest side before sending`, prefs.smallPhotos, setSmallPhotos, ImageDown)}
            </div>
          {:else if shown.key === 'voice'}
            {#if !hears && !served}<p class="note">{native.on ? "Speech recognition isn't available on this phone." : "This browser doesn't support voice typing."}</p>
            {:else}
              <div class="card">{@render toggle('Voice typing', 'Tap or hold the microphone', prefs.voice, (on) => setVoice('voice', on), Mic)}</div>
              {#if prefs.voice}
                {#if served}
                  <div class="card"><div class="line"><AudioLines /><span><b>Speech recognition</b>{#if earSays}<small>{earSays}</small>{/if}</span>
                    <Select pill label="Speech recognition" value={prefs.voiceWhere} options={ears} onchange={(to) => setVoiceWhere(to as VoiceWhere)} /></div></div>
                {/if}
                <h4>Languages</h4>
                <div class="card">
                  <div class="line"><Languages /><span><b>Primary language</b></span>
                    <Select pill label="Primary language" value={prefs.voiceLanguages[0] ?? ''} options={[{ value: '', label: 'System default' }, ...allTongues]} onchange={(to) => setVoiceLanguages(to ? [to, ...prefs.voiceLanguages.slice(1).filter((t) => t !== to)] : [])} /></div>
                  {#if prefs.voiceLanguages.length}
                    <div class="line"><Languages /><span><b>Second language</b></span>
                      <Select pill label="Second language" value={prefs.voiceLanguages[1] ?? ''} options={[{ value: '', label: 'None' }, ...allTongues.filter((t) => t.value !== prefs.voiceLanguages[0])]} onchange={(to) => setVoiceLanguages([prefs.voiceLanguages[0]!, ...(to ? [to] : [])])} /></div>
                  {/if}
                </div>
                {#if prefs.voiceWhere === 'server' || !hears}<!-- Nothing here listens -->
                {:else if here}
                  <h4>Recognition</h4>
                  <div class="card">
                    {@render toggle('On-device recognition', prefs.voiceLocal ? 'Audio stays on this phone' : 'Off. Audio may be sent to Google', prefs.voiceLocal, (on) => setVoice('voiceLocal', on), Smartphone)}
                    {#if prefs.voiceLocal}
                      {#each here as { tag, state, by, get, own } (tag)}
                        <div class="line"><Globe /><span><b>{languageBase(tag)}</b><small>{state === 'there' ? `${placeSays.there} · ${by}` : placeSays[state]}</small></span>
                          {#if state === 'can'}<button aria-label="Download {languageBase(tag)}" onclick={() => native.fetchTongue(get!, own)}><Download />Download</button>{/if}</div>
                      {/each}
                      {#if native.tongues?.own && allOf(native.tongues.own).length}
                        {const more = $derived(prefs.voiceOwn ? tongues.map((tag) => native.tongues!.own!.can.find((t) => sameLanguage(t, tag))).find(Boolean) : undefined)}
                        {@render toggle(native.tongues.own.name, 'Better accuracy. Sends usage statistics to Google', prefs.voiceOwn, (on) => setVoice('voiceOwn', on), Sparkles)}
                        {#if more && here.every((h) => h.state !== 'can')}
                          <div class="line"><Globe /><span><b>{native.tongues.own.name} model</b><small>Not downloaded</small></span><button aria-label="Download {native.tongues.own.name}" onclick={() => native.fetchTongue(more, true)}><Download />Download</button></div>
                        {/if}
                      {/if}
                    {:else}{@render names()}{/if}
                  </div>
                {:else if native.tongues}
                  <p class="note">On-device recognition isn't available on this phone. Audio may be sent to Google.</p>
                  <div class="card">{@render names()}</div>
                {:else}<p class="note">{native.on ? 'Audio may be sent to Google.' : "Audio may be sent to the browser's speech service."}</p>{/if}
                <h4>Behavior</h4>
                <div class="card">
                  {@render toggle('Send automatically', 'After hold to talk', prefs.voiceSends, (on) => setVoice('voiceSends', on), ArrowUp)}
                  {#if native.on && prefs.voiceWhere !== 'server'}{@render toggle('Pause media', 'While listening', prefs.voiceQuiet, (on) => setVoice('voiceQuiet', on), Pause)}{/if}
                </div>
              {/if}
            {/if}
          {:else if shown.key === 'new'}
            <div class="card">{@render toggle('Open new conversations automatically', 'When off, they start in the background', prefs.openNew, setOpenNew, SquareArrowOutUpRight)}</div>
            {#if agents.length}
              <h4>Enabled agents</h4>
              <div class="card">
                {#each agents as a (a.id)}
                  {const on = $derived(!off.includes(a))}
                  <label class="line">
                    <AgentMark agent={a.icon ?? a.kind} color={a.color} /><span><b>{a.label}</b></span>
                    <!-- One has to stay -->
                    <input type="checkbox" role="switch" aria-label={a.label} checked={on} disabled={on && agents.length - off.length < 2} onchange={(e) => setAgents(withAgent(prefs.agents, a.id, e.currentTarget.checked))} />
                  </label>
                {/each}
              </div>
            {/if}
          {:else if shown.key === 'panels'}
            {const PositionIcon = $derived(panelIcons[prefs.panelPlace])}
            <div class="card">
              <div class="line"><PositionIcon /><span><b>Position</b><small>On wide screens, panels open next to the conversation</small></span>
                <Select pill label="Panel position" value={prefs.panelPlace} options={panelPlaces.map((p) => ({ value: p, label: panelNames[p], icon: panelIcons[p] }))} onchange={(to) => setPanelPlace(to as PanelPlace)} /></div>
              {@render font('panels', 'Font', 'For logs, diffs and files. Monospace keeps tables aligned.')}
              <RangeField
                icon={ALargeSmall} label="Text size" hint="Logs shrink automatically to fit long lines" less="Smaller text in panels" more="Larger text in panels"
                value={panelSize} min={SMALLEST_PANEL} max={LARGEST_PANEL} step={1} says={(n) => (fonts.panelSize || n !== panelSize ? `${n} px` : 'Default')} onslide={(n) => (slid.panels = n)} onchange={setPanelSize} onreset={() => setPanelSize(undefined)}
              />
            </div>
          {:else if shown.key === 'gestures'}
            <div class="card">
              {#each sides as { side, icon: Icon, title, value } (side)}
                <div class="line"><Icon /><span><b>{title}</b><small>In a conversation</small></span>
                  <Select pill label={title} {value} options={sideOptions(value)} onchange={(to) => { setSide(side, to as SideAction); plays(side) }} /></div>
              {/each}
              {#each swipes as { name, icon, title, text } (name)}{@render toggle(title, text, prefs[name], (on) => { setSwipe(name, on); plays(name) }, icon)}{/each}
            </div>
          {:else if shown.key === 'usage'}
            <fieldset class="usage">
              <legend class="sr">Display style</legend>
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
            <div class="card">{@render toggle('Show values', 'Next to the bars', prefs.usageNumbers, (on) => setUsage(prefs.usage, on), Hash, prefs.usage === 'text')}</div>
          {:else if shown.key === 'keys'}
            <p class="note">Extra keys shown below the terminal on touch screens.</p>
            <KeysEditor />
          {:else if shown.key === 'bell'}
            <div class="card">
              {@render toggle('Notify me about agents', `When they need input or finish${prefs.bell && push.on ? ', even when this page is closed' : prefs.bell && native.notes ? ', even when the app is closed' : ''}`, prefs.bell, async (_, box) => { await app.bell(); box.checked = prefs.bell }, Bell)}
              {#if prefs.bell && push.on}
                <div class="line"><BellRing /><span><b>Test notification</b>{#if tested}<small role="status">{tested}</small>{/if}</span><button onclick={async (e) => { const button = e.currentTarget; button.disabled = true; tested = await push.test(); button.disabled = false }}><Send />Send</button></div>
              {/if}
            </div>
            {#if prefs.bell && !push.on && push.problem}<p class="note">{push.problem}</p>{/if}
          {:else if shown.key === 'offline'}
            <div class="card">{@render toggle('Save recent conversations', 'Read them offline, including images', prefs.offline, (on) => void offline.set(on), HardDriveDownload)}</div>
            <p class="note">Prompts written offline are always saved and sent once you are back online. Signing out deletes all saved data.</p>
          {:else}
            <div class="card">
              <div class="line"><UserRound /><span><b>{account.user}</b><small>Signed in</small></span><button onclick={() => void account.signOut()}><LogOut />Sign out</button></div>
            </div>
            <h4>Connected apps</h4>
            <Apps />
          {/if}
        </div>{/key}
      </div>
    {/if}
  </div>
  <input class="sr" type="file" accept=".ttf,.otf,.woff,.woff2" tabindex="-1" aria-label="Font file" bind:this={file} onchange={take} />
  {#if !phone.current}<CloseButton />{/if}
</dialog>

<style>
  .look {
    --tile: light-dark(color-mix(in srgb, var(--text) 4%, var(--solid)), color-mix(in srgb, var(--text) 6%, var(--solid)));
    --ease: cubic-bezier(0.05, 0.7, 0.1, 1);
    width: min(54rem, calc(100vw - 2rem)); height: min(42rem, calc(100dvh - 2rem)); overflow: hidden;
  }
  .look[open] { display: flex; flex-direction: column; }
  .both { display: grid; flex: 1; grid-template-columns: 15rem minmax(0, 1fr); gap: 1.5rem; min-height: 0; }
  nav { display: grid; align-content: start; gap: 0.75rem; margin: 0 -0.35rem; padding: 0.15rem 0.35rem; overflow-y: auto; overscroll-behavior: contain; }
  nav button { justify-content: flex-start; gap: 0.8rem; min-height: 3rem; padding: 0.4rem 0.7rem; border: 0; color: var(--text); text-align: left; }
  nav button:active:not(:disabled) { scale: none; }
  nav b { font-weight: 550; }
  nav button.plain[aria-current] { background: color-mix(in oklab, var(--link) 24%, var(--tile)); }
  .badge { display: grid; flex: none; place-items: center; width: 2rem; height: 2rem; border-radius: 50%; background: oklch(0.83 0.09 var(--tone)); color: oklch(0.32 0.08 var(--tone)); }
  .badge :global(svg) { width: 1.1rem; height: 1.1rem; }
  /* Its scrollbar ends before the round corners, and stands off the edge */
  .page { min-height: 0; margin: 0 -0.9rem 0 -0.35rem; padding: 0.15rem 0.9rem 0.5rem 0.35rem; overflow-y: auto; overscroll-behavior: contain; outline: none; }
  /* No grid: the preview has to stay in view beyond its own row */
  .in { display: flex; flex-direction: column; gap: 1.1rem; --behind-preview: var(--solid); animation: come 0.35s var(--ease); }
  @keyframes come { from { opacity: 0; translate: var(--from, 0) var(--up, 0.4rem); } }
  .title { margin: 0; font-size: 1.05rem; line-height: 2.4rem; }
  h4 { margin: 0.6rem 0 -0.5rem 1rem; color: var(--link); font-size: 0.93rem; font-weight: 600; }
  /* What belongs together: tiles that nearly touch, round at both ends */
  .card { display: grid; grid-template-columns: minmax(0, 1fr); gap: 2px; }
  .card > :global(*), nav button.plain { border-radius: 5px; background: var(--tile); transition: border-radius 0.3s var(--spring), background 0.15s; }
  .card > :global(:first-child) { border-top-left-radius: 20px; border-top-right-radius: 20px; }
  .card > :global(:last-child) { border-bottom-left-radius: 20px; border-bottom-right-radius: 20px; }
  .card > :global(:is(button, label):active) { border-radius: 26px; background: color-mix(in oklab, var(--text) 8%, var(--tile)); }
  .line { display: flex; align-items: center; gap: 1rem; min-height: 4rem; padding: 0.7rem 1.1rem; }
  .line > :global(svg) { width: 1.35rem; height: 1.35rem; color: var(--quiet); }
  .line > span:has(> b) { display: grid; flex: 1; gap: 0.1rem; min-width: 0; line-height: 1.35; }
  .line b { font-weight: 550; overflow-wrap: anywhere; }
  .line button { flex: none; }
  .line > button:not(:global(.select)) { border: 0; border-radius: 999px; background: color-mix(in oklab, var(--link) 22%, var(--tile)); }
  .line:has(:disabled) { opacity: 0.5; }
  small, .note { color: var(--quiet); font-size: 0.9rem; font-weight: 400; }
  .note { margin: 0 1.1rem; }

  /* On a phone a page of its own, as the settings of Android are: Back, a large title, then the tiles */
  :global(:root[data-phone]) .look {
    --tile: light-dark(var(--raised), color-mix(in srgb, var(--text) 9%, var(--well)));
    width: 100%; max-width: 100%; height: 100dvh; max-height: 100dvh; margin: 0; border: 0; border-radius: 0; background: var(--well);
    padding: env(safe-area-inset-top) env(safe-area-inset-right) 0 env(safe-area-inset-left);
    transition: opacity 0.2s, transform 0.4s var(--ease);
  }
  @starting-style { :global(:root[data-phone]) .look[open] { transform: translateX(18%); } }
  .bar { display: flex; flex: none; align-items: center; gap: 0.9rem; height: 4rem; padding: 0 1rem; font-size: 1.25rem; font-weight: 600; }
  .bar span { overflow: hidden; opacity: 0; translate: 0 0.5rem; text-overflow: ellipsis; white-space: nowrap; transition: opacity 0.2s, translate 0.3s var(--ease); }
  .bar.away span { opacity: 1; translate: none; }
  .back { flex: none; width: 2.75rem; min-height: 2.75rem; padding: 0; border: 0; border-radius: 50%; background: var(--tile); }
  .back :global(svg) { width: 1.35rem; height: 1.35rem; }
  .large { margin: 0; padding: 1.6rem 0.6rem 1.3rem; font-size: 2.1rem; font-weight: 550; line-height: 1.15; overflow-wrap: anywhere; animation: come 0.4s var(--ease); --from: 2.5rem; --up: 0; }
  :global(:root[data-phone]) .both { display: block; padding: 0 1rem max(1.5rem, env(safe-area-inset-bottom)); overflow-y: auto; overscroll-behavior: contain; }
  :global(:root[data-phone]) :is(nav, .page) { margin: 0; padding: 0; overflow: visible; }
  :global(:root[data-phone]) nav { gap: 1rem; }
  :global(:root[data-phone]) nav button { gap: 1.1rem; min-height: 4.6rem; padding: 0.7rem 1.1rem; }
  :global(:root[data-phone]) nav b { font-size: 1.08rem; }
  :global(:root[data-phone]) nav button > span:last-child { display: grid; flex: 1; min-width: 0; line-height: 1.35; }
  :global(:root[data-phone]) nav small { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  :global(:root[data-phone]) .badge { width: 2.6rem; height: 2.6rem; }
  :global(:root[data-phone]) .badge :global(svg) { width: 1.35rem; height: 1.35rem; }
  :global(:root[data-phone]) .in { --from: 2.5rem; --up: 0; --behind-preview: var(--well); }
  :global(:root[data-phone]) nav.returned { animation: come 0.35s var(--ease); }
  .returned { --from: -2.5rem; --up: 0; }
  :global(:root[data-phone]) .line { min-height: 4.6rem; }
  /* What is chosen stands under the title, and all of the tile opens the choice */
  :global(:root[data-phone]) .line:has(> :global(.select)) { position: relative; flex-wrap: wrap; align-content: center; row-gap: 0; }
  :global(:root[data-phone]) .line:has(> :global(.select)) > span { flex-basis: 70%; }
  :global(:root[data-phone]) .line > :global(.select) { flex: 0 1 100%; min-height: 0; padding: 0; border: 0; color: var(--link); scale: none; }
  :global(:root[data-phone]) .line > :global(svg ~ .select) { padding-left: 2.35rem; }
  :global(:root[data-phone]) .line > :global(.select > svg:last-child) { display: none; }
  :global(:root[data-phone]) .line > :global(.select)::after { content: ''; position: absolute; inset: 0; }
  @media (prefers-reduced-motion: reduce) { .in, .large, :global(:root[data-phone]) nav.returned { animation: none; } :global(:root[data-phone]) .look, .bar span { transition: none; } }
  fieldset { margin: 0; padding: 0; border: 0; }
  .sr, input[type='radio'] { position: absolute; width: 1px; height: 1px; min-height: 0; margin: 0; overflow: hidden; opacity: 0; clip-path: inset(50%); }
  label { position: relative; cursor: pointer; }
  /* Buttons that belong together; the chosen one is round */
  .schemes { display: flex; gap: 2px; }
  .schemes label { display: flex; flex: 1; align-items: center; justify-content: center; gap: 0.5rem; min-height: 3rem; border-radius: 8px; background: var(--tile); transition: background 0.2s, border-radius 0.35s var(--spring); }
  .schemes label:first-of-type { border-radius: 24px 8px 8px 24px; }
  .schemes label:last-of-type { border-radius: 8px 24px 24px 8px; }
  .schemes label:has(:checked) { border-radius: 24px; background: var(--link); color: var(--on-link); font-weight: 650; }
  .styles { display: grid; grid-template-columns: repeat(auto-fill, minmax(11.5rem, 1fr)); gap: 0.5rem; }
  .styles label { display: grid; gap: 0.2rem; padding: 0.5rem 0.75rem; border: 2px solid var(--edge); border-radius: 14px; }
  .styles label:has(:checked) { border-color: var(--link); font-weight: 650; }
  /* A list to choose from, with a round mark at the end of each */
  :global(:root[data-phone]) .styles { grid-template-columns: minmax(0, 1fr); gap: 2px; }
  :global(:root[data-phone]) .styles label { min-height: 4.6rem; padding: 0.7rem 4rem 0.7rem 1.1rem; border: 0; border-radius: 5px; background: var(--tile); transition: background 0.2s, border-radius 0.35s var(--spring); }
  :global(:root[data-phone]) .styles label:first-of-type { border-top-left-radius: 20px; border-top-right-radius: 20px; }
  :global(:root[data-phone]) .styles label:last-of-type { border-bottom-left-radius: 20px; border-bottom-right-radius: 20px; }
  :global(:root[data-phone]) .styles label:has(:checked) { border-radius: 26px; background: color-mix(in oklab, var(--link) 22%, var(--tile)); }
  :global(:root[data-phone]) .styles label::after { content: ''; position: absolute; top: calc(50% - 0.65rem); right: 1.3rem; width: 1.3rem; height: 1.3rem; border: 2px solid var(--quiet); border-radius: 50%; }
  :global(:root[data-phone]) .styles label:has(:checked)::after { border-color: var(--link); background: radial-gradient(circle, var(--link) 0 0.33rem, transparent 0.37rem); }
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
