// The breakpoints, in one place. Others' components still use `max-width: 50rem`.
import { MediaQuery } from 'svelte/reactivity'

/** One column: a narrow screen, or a phone on its side. Styles read it as `:root[data-phone]`. */
export const phone = new MediaQuery('(max-width: 50rem), (pointer: coarse) and (max-height: 32rem)')
/** Room for both, but not much: the rail, unless the user chose. */
export const tablet = new MediaQuery('(min-width: 50.0625rem) and (max-width: 64rem)')
export const touch = () => matchMedia('(pointer: coarse)').matches
