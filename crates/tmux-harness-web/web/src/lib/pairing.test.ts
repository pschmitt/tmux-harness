import { expect, test } from 'vitest'
import { pairingLink } from './pairing'

test('the link names the page, the code and the one app that may open it', () => {
  expect(pairingLink('https://agents.example.org', 'a-_1')).toBe(
    'intent://pair?url=https%3A%2F%2Fagents.example.org&code=a-_1#Intent;scheme=termuxpp;package=dev.pschmitt.termux;S.browser_fallback_url=https%3A%2F%2Fagents.example.org;end',
  )
})
