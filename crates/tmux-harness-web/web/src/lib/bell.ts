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

/** Turns the bell on or off; the answer says what it can do here. */
export async function toggleBell(): Promise<string> {
  prefs.bell = !prefs.bell
  localStorage.setItem('bell', prefs.bell ? 'on' : 'off')
  if (!prefs.bell) {
    void push.leave()
    return 'Bell off'
  }
  chime(true)
  if (native.on) return 'Bell on: a sound only, as the app has no notifications yet'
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
    chime(asks)
    // The gateway sends it, with more to it
    if (push.on) continue
    if (!document.hidden || !('Notification' in window) || Notification.permission !== 'granted') continue
    void notify(s.id, s.title || s.windowName, asks ? (s.dialog?.question ?? 'Needs you') : (s.lastSnippet ?? 'Done'), open)
  }
}
