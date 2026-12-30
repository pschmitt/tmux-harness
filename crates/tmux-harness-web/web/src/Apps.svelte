<script lang="ts">
  import { onMount } from 'svelte'
  import { Smartphone, Link2, Unlink } from '@lucide/svelte'
  import { call, reason } from './lib/api'
  import { ago } from './lib/timeline'
  import { pairingLink } from './lib/pairing'

  interface App { id: string; name: string; used: number }

  const when = (used: number) => (Date.now() / 1000 - used < 60 ? 'just used' : `last used ${ago(used)} ago`)
  const phone = /Android/.test(navigator.userAgent)
  let apps = $state<App[]>()
  let problem = $state('')
  let busy = $state(false)
  /** The one whose end was asked for once: a second press does it. */
  let sure = $state('')

  async function load() {
    try {
      apps = await call<App[]>('GET', '/auth/apps')
      problem = ''
    } catch (error) {
      problem = reason(error)
    }
  }
  onMount(load)

  async function connect() {
    busy = true
    try {
      const { code } = await call<{ code: string }>('POST', '/auth/apps/code')
      location.href = pairingLink(location.origin, code)
    } catch (error) {
      problem = reason(error)
    }
    busy = false
  }

  async function end(app: App) {
    if (sure !== app.id) {
      sure = app.id
      return
    }
    try {
      await call('POST', `/auth/apps/${encodeURIComponent(app.id)}/revoke`)
    } catch (error) {
      problem = reason(error)
      return
    }
    await load()
  }
</script>

<!-- Back from the app, it is in the list -->
<svelte:document onvisibilitychange={() => { if (!document.hidden) void load() }} />

{#if apps?.length}
  <ul>
    {#each apps as app (app.id)}
      <li>
        <Smartphone />
        <span><strong>{app.name}</strong><small>{when(app.used)}</small></span>
        <button class={['plain', { danger: sure === app.id }]} onclick={() => end(app)} onblur={() => (sure = '')} aria-label="{sure === app.id ? 'Really disconnect' : 'Disconnect'} {app.name}"><Unlink />{sure === app.id ? 'Really?' : 'Disconnect'}</button>
      </li>
    {/each}
  </ul>
{/if}
{#if phone}
  <button class="connect" disabled={busy} onclick={connect}><Link2 />Connect TermuxPP</button>
  <p>Its Chat View then reaches the agents of all hosts through this page. It needs a TermuxPP that can do this; if nothing opens, update it first.</p>
{:else}
  <p>To connect TermuxPP, open these settings in the browser on the phone.</p>
{/if}
{#if problem}<p class="problem" role="alert">{problem}</p>{/if}

<style>
  ul { display: grid; gap: 2px; margin: 0 0 0.9rem; padding: 0; list-style: none; }
  li { display: flex; align-items: center; gap: 1rem; min-height: 4rem; padding: 0.5rem 0.5rem 0.5rem 1.1rem; border-radius: 5px; background: var(--tile); }
  li:first-child { border-top-left-radius: 20px; border-top-right-radius: 20px; }
  li:last-child { border-bottom-left-radius: 20px; border-bottom-right-radius: 20px; }
  .connect { min-height: 3rem; padding-inline: 1.3rem; border: 0; border-radius: 999px; background: color-mix(in oklab, var(--link) 22%, var(--tile)); }
  li > :global(svg) { flex: none; width: 1.25rem; color: var(--quiet); }
  li > span { display: grid; flex: 1; min-width: 0; }
  strong { overflow: hidden; font-weight: 600; text-overflow: ellipsis; white-space: nowrap; }
  small, p { color: var(--quiet); font-size: 0.88rem; }
  p { margin: 0.4rem 0 0; }
  .problem, .danger { color: var(--failed); }
</style>
