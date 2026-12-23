<script lang="ts">
  import { Monitor, Moon, Sun } from '@lucide/svelte'
  import { prefs, schemes, setScheme, setTheme, themeNames, themes } from './lib/prefs.svelte'

  let { onclose }: { onclose: () => void } = $props()

  const light = { system: { icon: Monitor, name: 'System' }, dark: { icon: Moon, name: 'Dark' }, light: { icon: Sun, name: 'Light' } }
</script>

<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_noninteractive_element_interactions -->
<dialog class="look" aria-labelledby="look" {@attach (box) => box.showModal()} {onclose} onclick={(e) => { if (e.target === e.currentTarget) e.currentTarget.close() }}>
  <div class="all">
    <h2 id="look">Appearance</h2>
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
    <div class="actions"><button onclick={(e) => e.currentTarget.closest('dialog')!.close()}>Done</button></div>
  </div>
</dialog>

<style>
  .look { width: min(34rem, calc(100vw - 2rem)); padding: 0; }
  .all { padding: 1.25rem; }
  fieldset { margin: 0; padding: 0; border: 0; }
  .sr, input { position: absolute; width: 1px; height: 1px; min-height: 0; margin: 0; overflow: hidden; opacity: 0; clip-path: inset(50%); }
  label { position: relative; cursor: pointer; }
  .schemes { display: flex; gap: 0.25rem; padding: 0.25rem; border-radius: 14px; background: var(--well); }
  .schemes label { display: flex; flex: 1; align-items: center; justify-content: center; gap: 0.5rem; min-height: 2.75rem; border-radius: 11px; color: var(--quiet); transition: background 0.15s; }
  .schemes label:has(:checked) { background: var(--raised); color: var(--text); font-weight: 650; }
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
