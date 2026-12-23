import '@fontsource-variable/atkinson-hyperlegible-next/wght.css'
import '@fontsource-variable/atkinson-hyperlegible-mono/wght.css'
import './app.css'
import { mount } from 'svelte'
import App from './App.svelte'
import { applyLook } from './lib/prefs.svelte'

applyLook()

mount(App, { target: document.getElementById('app')! })
