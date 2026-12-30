// The files a prompt takes along. They are uploaded as soon as they are chosen; each conversation keeps its
// own until they are sent, also while another one is shown.

import { account } from './account.svelte'
import { BACK, session } from './api'
import { MAX_UPLOAD, failure, headerName, refusal, size, unwanted } from './attachment'
import type { Kept } from './deliver'
import { native } from './native.svelte'
import { cleaned, shrunk } from './photo'
import { prefs } from './prefs.svelte'
import { toast } from './toasts.svelte'

const AT_A_TIME = 3
const MOST = 20
const THUMB = 112

export interface Attachment {
  key: number
  file: File
  name: string
  /** A data: URL of an image, which the page's policy lets through. */
  thumb: string
  progress: number
  /** `held`: the server cannot be reached; it goes up with the prompt. */
  state: 'queued' | 'uploading' | 'held' | 'done' | 'failed'
  error: string
  /** Once uploaded: what the daemon calls it, and where it put it. */
  id?: string
  path?: string
}

let keys = 0
const requests = new Map<number, XMLHttpRequest>()
const trays = new Map<string, Tray>()

export class Tray {
  items = $state<Attachment[]>([])

  constructor(readonly conversation: string) {}

  /** Some will never go up. All others can be sent any time: what is not up yet goes with the prompt. */
  get failed() {
    return this.items.some((a) => a.state === 'failed')
  }

  add(files: Iterable<File>) {
    for (const file of files) {
      if (this.items.length >= MOST) return toast(`Not more than ${MOST} files at once`)
      const no = refusal(file.size)
      this.items.push({
        key: ++keys, file, name: file.name || 'file', thumb: '', progress: 0,
        state: no ? 'failed' : 'queued', error: no ?? '',
      })
      if (file.type.startsWith('image/') && file.size <= MAX_UPLOAD) void thumbnail(file, this.items.at(-1)!)
    }
    pump()
  }

  retry(a: Attachment) {
    a.state = 'queued'
    a.error = ''
    a.progress = 0
    pump()
  }

  remove(a: Attachment) {
    this.items = this.items.filter((other) => other.key !== a.key)
    requests.get(a.key)?.abort()
  }

  /** Another version of it in its place. False when it is on its way already. */
  replace(a: Attachment, file: File) {
    const at = this.items.findIndex((other) => other.key === a.key)
    if (at < 0) return false
    this.items[at] = { key: ++keys, file, name: file.name, thumb: a.thumb, progress: 0, state: 'queued', error: '' }
    requests.get(a.key)?.abort()
    void thumbnail(file, this.items[at]!)
    pump()
    return true
  }

  /** For sending; `restore` brings them back. */
  take(): Attachment[] {
    const taken = this.items
    this.items = []
    // From here on the outbox brings them, however long that takes
    for (const a of taken) requests.get(a.key)?.abort()
    return taken
  }
  restore(taken: Attachment[]) {
    this.items = [...taken, ...this.items]
    pump()
  }
  /** Those of a prompt that was not sent. */
  putBack(kept: Kept[]) {
    this.add(kept.map((k) => new File([k.data], k.name, { type: k.type })))
  }
}

/** Files that no prompt has taken along yet. */
export const unsent = () => [...trays.values()].some((t) => t.items.length > 0)

export function tray(conversation: string): Tray {
  let found = trays.get(conversation)
  if (!found) trays.set(conversation, (found = new Tray(conversation)))
  return found
}

native.pasted = (to, files) => tray(to).add(files)

for (const again of ['online', BACK]) {
  addEventListener(again, () => {
    for (const t of trays.values()) for (const a of t.items) if (a.state === 'held') a.state = 'queued'
    pump()
  })
}

function pump() {
  for (const t of trays.values()) {
    for (const a of t.items) {
      if (requests.size >= AT_A_TIME) return
      if (a.state === 'queued') upload(t.conversation, a)
    }
  }
}

// fetch tells nothing about how much of a body has gone
function upload(conversation: string, a: Attachment) {
  const xhr = new XMLHttpRequest()
  requests.set(a.key, xhr)
  a.state = 'uploading'
  xhr.open('POST', `${session(conversation)}/upload`)
  xhr.upload.onprogress = (event) => {
    if (event.lengthComputable) a.progress = event.loaded / event.total
  }
  xhr.onloadend = () => {
    requests.delete(a.key)
    let done: { id?: string; path?: string } = {}
    try {
      if (xhr.status === 200) done = JSON.parse(xhr.responseText)
    } catch {
      // Then it is not the daemon that answered
    }
    if (done.id) Object.assign(a, { state: 'done', id: done.id, path: done.path, progress: 1 })
    else {
      if (xhr.status === 401) account.out = true
      a.state = unwanted(xhr.status) ? 'failed' : 'held'
      if (a.state === 'failed') a.error = a.file.size > MAX_UPLOAD ? `Over the limit of ${size(MAX_UPLOAD)}.` : failure(xhr.status, xhr.responseText)
    }
    pump()
  }
  void toSend(a.file).then((file) => {
    // Meanwhile it may have been removed, or gone with its prompt: ending a request that has not begun does nothing
    if (tray(conversation).items.some((one) => one.key === a.key)) {
      xhr.setRequestHeader('Content-Type', file.type || 'application/octet-stream')
      xhr.setRequestHeader('X-Filename', headerName(file === a.file ? a.name : file.name))
      return xhr.send(file)
    }
    requests.delete(a.key)
    pump()
  })
}

/** What of a chosen file leaves this browser. */
export async function toSend(file: File): Promise<File> {
  // One that the browser cannot read goes as it is
  const small = prefs.smallPhotos ? await shrunk(file, !prefs.cleanPhotos).catch(() => file) : file
  return prefs.cleanPhotos ? cleaned(small).catch(() => small) : small
}

/** Decoded from the file itself, so the policy needs no blob: images. */
export async function thumbOf(file: Blob): Promise<string> {
  const bitmap = await createImageBitmap(file)
  const canvas = document.createElement('canvas')
  canvas.width = canvas.height = THUMB
  const side = Math.min(bitmap.width, bitmap.height)
  canvas.getContext('2d')!.drawImage(bitmap, (bitmap.width - side) / 2, (bitmap.height - side) / 2, side, side, 0, 0, THUMB, THUMB)
  bitmap.close()
  return canvas.toDataURL('image/webp', 0.8)
}
async function thumbnail(file: File, a: Attachment) {
  try {
    a.thumb = await thumbOf(file)
  } catch {
    // A format the browser cannot read gets the icon of a file
  }
}
