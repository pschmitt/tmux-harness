import { native } from './native.svelte'
import { prefs } from './prefs.svelte'
import { push } from './push.svelte'
import { notify } from './pwa.svelte'
import type { Session, State } from './types'

let audio: AudioContext | undefined

/** Two soft notes: rising when the agent asks, falling when it is done. */
function chime(rising: boolean) {
  audio ??= new AudioContext()
  // A page nobody has touched yet may not make a sound
  void audio.resume().catch(() => {})
  const notes = rising ? [659, 988] : [784, 523]
  notes.forEach((frequency, i) => {
    const at = audio!.currentTime + i * 0.13
    const tone = audio!.createOscillator()
    const volume = audio!.createGain()
    tone.type = 'sine'
    tone.frequency.value = frequency
    volume.gain.setValueAtTime(0, at)
    volume.gain.linearRampToValueAtTime(0.12, at + 0.015)
    volume.gain.exponentialRampToValueAtTime(0.0001, at + 0.5)
    tone.connect(volume).connect(audio!.destination)
    tone.start(at)
    tone.stop(at + 0.5)
  })
}

function set(on: boolean) {
  prefs.bell = on
  localStorage.setItem('bell', on ? 'on' : 'off')
}
// The app's notifications and the bell are one switch, wherever it is pressed
native.belled = set

/** Turns the bell on or off; the answer says what it can do here. */
export async function toggleBell(): Promise<string> {
  set(!prefs.bell)
  if (!prefs.bell) {
    if (native.notes) void native.bell(false)
    void push.leave()
    return 'Bell off'
  }
  chime(true)
  if (native.on) {
    if (!native.options) return 'Bell on: a sound only. A newer app has notifications too'
    const { on, problem } = await native.bell(true)
    return on ? 'Bell on: a sound, and a notification while the app is not open' : `Bell on: a sound only. ${problem ?? ''}`
  }
  const allowed = 'Notification' in window && (await Notification.requestPermission()) === 'granted'
  if (allowed) await push.join()
  if (push.on) return 'Bell on: a sound, and a notification while the page is hidden or closed'
  return allowed ? 'Bell on: a sound, and a notification while the page is hidden' : 'Bell on: a sound only, this browser blocks notifications'
}

const before = new Map<string, State | undefined>()

/** Rings for conversations that began to wait or finished since the last call. */
export function ring(all: Session[], looking: string, open: (id: string) => void) {
  for (const s of all) {
    const was = before.get(s.id)
    const known = before.has(s.id)
    before.set(s.id, s.state)
    if (!known || was === s.state || !prefs.bell) continue
    const asks = s.state === 'waiting' || s.state === 'error'
    if (!asks && !(s.state === 'done' && was === 'working')) continue
    if (!document.hidden && s.id === looking) continue
    if (native.rings) continue
    // Out of sight the app tells of it, with a sound of its own
    if (native.notes && document.hidden) continue
    chime(asks)
    // The gateway sends it, with more to it
    if (push.on) continue
    if (!document.hidden || !('Notification' in window) || Notification.permission !== 'granted') continue
    void notify(s.id, s.title || s.windowName, asks ? (s.dialog?.question ?? 'Needs you') : (s.lastSnippet ?? 'Done'), open)
  }
}
