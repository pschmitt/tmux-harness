/** A conversation has another id now, as one does shortly after it started: what is written for it goes along. */
export function keepDraft(old: string, now: string) {
  const text = old === now ? null : localStorage.getItem(`draft:${old}`)
  if (!text) return
  if (!localStorage.getItem(`draft:${now}`)) localStorage.setItem(`draft:${now}`, text)
  localStorage.removeItem(`draft:${old}`)
}

/** For a conversation that is not looked at: after what is written for it already. */
export function addToDraft(id: string, text: string) {
  const before = localStorage.getItem(`draft:${id}`)
  localStorage.setItem(`draft:${id}`, before ? `${before}\n${text}` : text)
}
