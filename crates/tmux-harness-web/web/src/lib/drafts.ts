/** A conversation has another id now, as one does shortly after it started: what is written for it goes along. */
export function keepDraft(old: string, now: string) {
  const text = old === now ? null : localStorage.getItem(`draft:${old}`)
  if (!text) return
  if (!localStorage.getItem(`draft:${now}`)) localStorage.setItem(`draft:${now}`, text)
  localStorage.removeItem(`draft:${old}`)
}
