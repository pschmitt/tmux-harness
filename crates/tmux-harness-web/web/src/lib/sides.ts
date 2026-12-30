// What a swipe to the side over a conversation does.

export const sideActions = ['next', 'previous', 'list', 'latest', 'terminal', 'new', 'app', 'off'] as const
export type SideAction = (typeof sideActions)[number]
export type Side = 'left' | 'right'

export const sideNames: Record<SideAction, string> = {
  next: 'Next conversation',
  previous: 'Previous conversation',
  list: 'All conversations',
  latest: 'Go to latest',
  terminal: 'Show the terminal',
  new: 'New conversation',
  app: "The app's own",
  off: 'Nothing',
}

/** Which conversation comes in from the side, if one does: the finger pulls it along then. */
export const stepOf = (action: SideAction) => (action === 'next' ? 1 : action === 'previous' ? -1 : 0)

export const isSideAction = (given: unknown): given is SideAction => sideActions.includes(given as SideAction)

/** As it was chosen here; before there was a choice of what they do, both were on or off. */
export function sideOf(kept: string | null, both: string | null, usual: SideAction): SideAction {
  return isSideAction(kept) ? kept : both === 'off' ? 'off' : usual
}
