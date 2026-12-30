import '@fontsource-variable/atkinson-hyperlegible-next/wght.css'
import '@fontsource-variable/atkinson-hyperlegible-mono/wght.css'
import './fonts/symbols.css'
import './app.css'
import { mount } from 'svelte'
import { restorePlace } from './lib/account.svelte'
import App from './App.svelte'
import { startFonts } from './lib/fonts.svelte'
import { applyLook } from './lib/prefs.svelte'
import { keepShell } from './lib/pwa.svelte'
import { dressAgain } from './lib/wishes.svelte'

applyLook()
void startFonts()
dressAgain()
restorePlace()

mount(App, { target: document.getElementById('app')! })
// It fades (app.css) over the page, which is there by then
const start = document.getElementById('start')
start?.addEventListener('animationend', ({ target }) => { if (target === start) start.remove() })
start?.classList.add('over')
// Without motion, and in the app, there is nothing to wait for
if (!start?.getAnimations().length) start?.remove()
void keepShell()
