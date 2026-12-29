<!-- The way out of every dialog, in its top right corner. Goes last in the dialog, so that what it is for gets the focus. -->
<script lang="ts">
  import { X } from '@lucide/svelte'

  /** `label`: where a page has another "Close" beside it. */
  let { label = 'Close', onclick }: { label?: string; onclick?: () => void } = $props()
</script>

<button type="button" class="leave" aria-label={label} title="Close (Esc)" onclick={(e) => (onclick ? onclick() : e.currentTarget.closest('dialog')!.close())}><X /></button>
