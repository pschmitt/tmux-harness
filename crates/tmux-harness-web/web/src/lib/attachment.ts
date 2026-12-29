// The text side of uploads.

/** As the daemon has it. */
export const MAX_UPLOAD = 250 * 1024 * 1024

export function size(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`
  const units = ['KiB', 'MiB', 'GiB']
  let value = bytes / 1024
  let unit = 0
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024
    unit++
  }
  return `${value < 10 ? Math.round(value * 10) / 10 : Math.round(value)} ${units[unit]}`
}

/** A header takes printable ASCII; the daemon keeps less than that of a name anyway. */
export const headerName = (name: string) => name.replace(/[^\x20-\x7e]/g, '_')

/** Why a file cannot be sent at all. */
export function refusal(bytes: number): string | undefined {
  if (!bytes) return 'The file is empty.'
  if (bytes > MAX_UPLOAD) return `${size(bytes)} is over the limit of ${size(MAX_UPLOAD)}.`
}

/** Whether the daemon, or a proxy in front of it, will not have this file. Any other failure passes: the file goes with the prompt. */
export const unwanted = (status: number) => status >= 400 && status < 500 && ![401, 404, 408, 410, 425, 429].includes(status)

/** Why an upload failed, from the answer to it. */
export function failure(status: number, body: string): string {
  let message = body.trim()
  try {
    message = JSON.parse(message).message ?? ''
  } catch {
    // The daemon answers in plain text
  }
  // A proxy in front may have a lower limit, and answers with a page
  if (message.startsWith('<')) message = ''
  if (status === 413) return message || 'The file is too large for the server or the proxy in front of it.'
  if (!status) return 'The connection was lost.'
  return message.slice(0, 200) || `The upload failed (${status}).`
}

/**
 * Whether a prompt of the transcript is the one sent with `paths`: there an image's path is left out or read
 * as `[Image #N]`, the path of any other file stays.
 */
export function sameUpload(sent: string, seen: string, paths: string[]): boolean {
  let rest = seen
  for (const path of paths) rest = rest.replaceAll(path, '')
  const plain = (text: string) => text.replace(/\[Image #\d+\]/g, '').replace(/\s+/g, ' ').trim()
  return plain(rest) === plain(sent)
}

/** The daemon's name for an upload: the hash of the file, then the name it came with. */
const UPLOAD = /^(\s*(?:\[Image #\d+\]\s*)*)(["']?)\/\S*\/tmux-harness\/uploads\/[0-9a-f]{24}_([\w.-]+)\2(?:\s+|$)/

/** The files a prompt begins with, by their names, and the prompt without their paths. */
export function attached(text: string): { files: string[]; text: string } {
  const files: string[] = []
  for (let found; (found = UPLOAD.exec(text)); text = found[1] + text.slice(found[0].length)) files.push(found[3]!)
  return { files, text }
}

/** The daemon's reason as a sentence of its own. */
export const sentence = (reason = '') => reason && reason.charAt(0).toUpperCase() + reason.slice(1).replace(/(?<![.!?])$/, '.')

/** A prompt without the `[Image #N]` in front of it, which stand for the images that are shown with it. */
export function words(text: string, images = 0): string {
  const marks = images ? (text.match(/^(\s*\[Image #\d+\])+\s*/)?.[0] ?? '') : ''
  return marks.split('[').length - 1 > images ? text : text.slice(marks.length)
}

/** A prompt in a line: what it says, else the names of its files. */
export function promptText(text: string, images = 0): string {
  const prompt = attached(text)
  return words(prompt.text, images) || prompt.files.join(', ')
}

/** As an address the page's policy lets an image have, which it does not for blob: ones. */
export const dataUrl = (file: Blob) => new Promise<string>((resolve, reject) => {
  const reader = new FileReader()
  reader.onload = () => resolve(reader.result as string)
  reader.onerror = () => reject(reader.error)
  reader.readAsDataURL(file)
})
