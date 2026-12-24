/**
 * What opens TermuxPP with a code. As an intent it goes to that app only: the
 * code is worth a token, and any app can claim the scheme for itself. Where it
 * is missing or too old, the browser stays on the page.
 */
export function pairingLink(origin: string, code: string) {
  const query = `url=${encodeURIComponent(origin)}&code=${encodeURIComponent(code)}`
  return `intent://pair?${query}#Intent;scheme=termuxpp;package=dev.pschmitt.termux;S.browser_fallback_url=${encodeURIComponent(origin)};end`
}
