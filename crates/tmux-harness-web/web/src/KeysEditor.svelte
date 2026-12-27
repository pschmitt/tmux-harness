<script lang="ts">
  import { ChevronLeft, ChevronRight, Copy, Plus, RotateCcw, Trash2 } from '@lucide/svelte'
  import { onMount } from 'svelte'
  import JsonField from './JsonField.svelte'
  import Keycap from './Keycap.svelte'
  import { copyText } from './lib/copy'
  import { parse } from './lib/extrakeys'
  import { extraKeys } from './lib/extrakeys.svelte'
  import { pretty, wrongLine } from './lib/json'

  type Raw = string | Record<string, unknown>

  onMount(() => void extraKeys.load())

  /** The rows as they are written, with what the page does not know. */
  let rows = $derived.by((): Raw[][] => {
    const config = extraKeys.config
    return (Array.isArray(config) ? config : (config as { keys: Raw[][] }).keys) as Raw[][]
  })
  let at = $state<{ y: number; x: number }>()
  let picked = $derived(at && rows[at.y]?.[at.x])
  let problem = $state('')
  /** The JSON as it is being typed, and the line that is wrong in it. */
  let text = $state<string>()
  let wrong = $state<number>()
  let written = $derived(text ?? pretty(extraKeys.config))

  /** Keeps it when it can be read. */
  function save(config: unknown) {
    try {
      parse(config)
      extraKeys.set(config)
      problem = ''
    } catch (error) {
      problem = (error as Error).message
    }
  }
  function keep(next: Raw[][]) {
    const config = extraKeys.config
    text = wrong = undefined
    save(Array.isArray(config) ? next : { ...(config as object), keys: next })
  }
  const put = (key: Raw) => keep(rows.map((row, y) => (y === at!.y ? row.map((k, x) => (x === at!.x ? key : k)) : row)))
  const shape = (raw: Raw): Record<string, unknown> => (typeof raw === 'string' ? { key: raw } : raw)

  const fields = [
    ['key', 'Key', 'ESC, F5, ~'], ['display', 'Label', 'Its own'], ['hold', 'Long press', 'SHIFT'],
    ['popup', 'Swipe up', 'PGUP'], ['double-tap', 'Double tap', '/'],
  ] as const
  type Field = (typeof fields)[number][0]
  /** As one writes it: a key, keys with blanks between, or `action:…`. */
  function shown(raw: Raw, field: Field): string {
    const key = shape(raw)
    if (field === 'display') return String(key.display ?? '')
    const value = field === 'key' ? key : key[field]
    if (typeof value === 'string') return value
    const act = (value ?? {}) as Record<string, unknown>
    return act.action ? `action:${String(act.action)}` : String(act.key ?? act.macro ?? '')
  }
  function change(field: Field, value: string) {
    const { key, macro, action, command, ...rest } = shape(picked!)
    const act = (v: string): Record<string, unknown> => (v.startsWith('action:') ? { action: v.slice(7).trim() } : v.trim().includes(' ') ? { macro: v.trim() } : { key: v.trim() })
    const next: Record<string, unknown> = field === 'key' ? { ...act(value), ...rest } : { ...shape(picked!) }
    if (field === 'display') next.display = value
    else if (field !== 'key') {
      const old = next[field]
      next[field] = typeof old === 'object' && old !== null && 'display' in old ? { ...act(value), display: old.display } : act(value)
    }
    if (field !== 'key' && !value.trim()) delete next[field]
    // A key has one or the other
    if (field === 'hold' && next.hold) delete next.menu
    put(Object.keys(next).length === 1 && typeof next.key === 'string' ? next.key : next)
  }
  function add(y: number) {
    keep(rows.map((row, i) => (i === y ? [...row, '/'] : row)))
    if (!problem) at = { y, x: rows[y]!.length - 1 }
  }
  function shift(by: number) {
    const { y, x } = at!
    const row = [...rows[y]!]
    ;[row[x], row[x + by]] = [row[x + by]!, row[x]!]
    keep(rows.map((r, i) => (i === y ? row : r)))
    at = { y, x: x + by }
  }
  function remove() {
    const { y, x } = at!
    keep(rows.map((row, i) => (i === y ? row.filter((_, j) => j !== x) : row)))
    if (!problem) at = undefined
  }
  function reset() {
    extraKeys.reset()
    at = text = wrong = undefined
    problem = ''
  }
  /** A key the page leaves out still shows, by its name. */
  const cap = (raw: Raw) => {
    try {
      return parse([[raw]]).rows[0]![0]!
    } catch {
      return { label: raw === '' ? '' : String(shape(raw).display ?? shape(raw).action ?? shape(raw).command ?? '?') }
    }
  }
  function write(next: string) {
    text = next
    at = undefined
    wrong = wrongLine(next)
    if (wrong) problem = `Not JSON yet: look at line ${wrong}.`
    else save(JSON.parse(next))
  }
</script>

<div class="rows">
  {#each rows as row, y (y)}
    <div class="row" role="group" aria-label="Row {y + 1}">
      {#each row as raw, x (x)}
        <button aria-pressed={at?.y === y && at.x === x} aria-label={cap(raw).label || 'Gap'} onclick={() => (at = at?.y === y && at.x === x ? undefined : { y, x })}><Keycap act={cap(raw)} /></button>
      {/each}
      <button class="plain add" aria-label="Add a key to row {y + 1}" title="Add a key" onclick={() => add(y)}><Plus /></button>
    </div>
  {/each}
</div>
{#if at && picked !== undefined}
  <div class="one" role="group" aria-label="The chosen key">
    {#each fields as [field, name, example] (field)}
      <label>{name}<input value={shown(picked, field)} placeholder={example} autocapitalize="off" autocomplete="off" spellcheck="false" onchange={(e) => change(field, e.currentTarget.value)} /></label>
    {/each}
    <div class="tools">
      <button class="plain icon" aria-label="Move left" title="Move left" disabled={at.x === 0} onclick={() => shift(-1)}><ChevronLeft /></button>
      <button class="plain icon" aria-label="Move right" title="Move right" disabled={at.x === rows[at.y]!.length - 1} onclick={() => shift(1)}><ChevronRight /></button>
      <button class="plain icon danger" aria-label="Remove the key" title="Remove the key" onclick={remove}><Trash2 /></button>
    </div>
  </div>
{:else}<p class="quiet">Tap a key to change it.</p>{/if}
{#if problem}<p class="problem" role="alert">{problem}</p>{/if}
{#if extraKeys.layout.skipped.length}<p class="quiet">Left out, as this page cannot do it: {extraKeys.layout.skipped.join(', ')}.</p>{/if}
<details ontoggle={(e) => { if (!e.currentTarget.open && text !== undefined) text = wrong = undefined, problem = '' }}>
  <summary>JSON</summary>
  <div class="about">
    <p class="quiet">The same as <code>extra-keys.keys</code> in TermuxPP.</p>
    <button class="plain" onclick={() => copyText(written)}><Copy />Copy</button>
  </div>
  <JsonField label="The keys as JSON" value={written} {wrong} oninput={write} />
</details>
{#if extraKeys.own !== undefined}<button class="plain" onclick={reset}><RotateCcw />Back to the usual keys</button>{/if}

<style>
  .rows { display: grid; gap: 6px; padding: 8px 6px; border-radius: 14px; background: var(--side); }
  .row { display: flex; gap: 5px; }
  .row button { flex: 1 1 0; min-width: 0; min-height: 2.6rem; padding: 0; border: 0; border-radius: 9px; font-size: 0.9rem; font-weight: 500; white-space: nowrap; }
  .row button[aria-pressed='true'] { background: var(--link); color: var(--on-link); }
  .row .add { flex: 0 0 2rem; color: var(--quiet); }
  .one { display: grid; grid-template-columns: repeat(auto-fill, minmax(8.5rem, 1fr)); gap: 0.6rem; margin-top: 0.75rem; }
  .one label { display: grid; gap: 0.2rem; color: var(--quiet); font-size: 0.88rem; }
  .one input { color: var(--text); font-family: var(--mono); font-size: 1rem; }
  .tools { display: flex; align-items: end; }
  p { margin-top: 0.5rem; font-size: 0.9rem; }
  details { margin-top: 0.5rem; }
  summary { min-height: 2.5rem; line-height: 2.5rem; cursor: pointer; }
  .about { display: flex; align-items: center; justify-content: space-between; gap: 0.5rem; }
  .about p { margin: 0; }
</style>
