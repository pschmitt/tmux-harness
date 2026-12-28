import '@fontsource-variable/atkinson-hyperlegible-next/wght.css'
import '@fontsource-variable/atkinson-hyperlegible-mono/wght.css'
import './fonts/symbols.css'
import './app.css'
import { mount } from 'svelte'
import { restorePlace } from './lib/account.svelte'
import App from './App.svelte'
import { applyLook } from './lib/prefs.svelte'
import { keepShell } from './lib/pwa.svelte'

applyLook()
restorePlace()

mount(App, { target: document.getElementById('app')! })
void keepShell()
