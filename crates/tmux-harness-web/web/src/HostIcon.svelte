<!-- What stands before a computer's name: its own icon in its own colour, where the server was told of them. -->
<script lang="ts">
  import { Cloud, Cpu, Database, HardDrive, House, Laptop, Monitor, PcCase, Router, Server, Smartphone, Tablet } from '@lucide/svelte'
  import { sessions } from './lib/sessions.svelte'

  /** `small`: in a line of text. */
  let { host, small = false }: { host: string; small?: boolean } = $props()

  const ICONS = { laptop: Laptop, desktop: PcCase, monitor: Monitor, server: Server, home: House, cloud: Cloud, mini: HardDrive, nas: Database, board: Cpu, router: Router, phone: Smartphone, tablet: Tablet }
  let look = $derived(sessions.on(host))
  let icon = $derived(look?.icon ?? '')
  let Icon = $derived(ICONS[icon as keyof typeof ICONS] ?? Server)
  let style = $derived(look?.color && `--host: ${look.color}`)
</script>

{#if icon && !/^[a-z0-9-]+$/.test(icon)}
  <span class={['host-icon glyph', { small, coloured: look?.color }]} {style} aria-hidden="true">{icon}</span>
{:else}
  <Icon class={`host-icon${small ? ' small' : ''}${look?.color ? ' coloured' : ''}`} {style} />
{/if}
