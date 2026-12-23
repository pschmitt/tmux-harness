interface Face { url: string; weight: string; style: 'normal' | 'italic' }

let loading: Promise<string> | undefined

/** The family of the font the server gives to terminals, once it is loaded; '' without one. */
export const ownFont = () => (loading ??= load())

async function load(): Promise<string> {
  try {
    const response = await fetch('/fonts')
    if (!response.ok) throw new Error(response.statusText)
    const faces: Face[] = await response.json()
    if (!faces.length) return ''
    const loaded = await Promise.all(faces.map(({ url, weight, style }) => new FontFace('Own Terminal Font', `url(${url})`, { weight, style }).load()))
    for (const face of loaded) document.fonts.add(face)
    return 'Own Terminal Font'
  } catch {
    // Asked again with the next terminal
    loading = undefined
    return ''
  }
}
