import { describe, expect, it } from 'vitest'
import { MAX_UPLOAD, failure, headerName, refusal, sameUpload, size, words } from './attachment'

describe('uploads', () => {
  it('writes sizes', () => {
    expect(size(12)).toBe('12 B')
    expect(size(2048)).toBe('2 KiB')
    expect(size(MAX_UPLOAD)).toBe('250 MiB')
  })
  it('refuses what the daemon would', () => {
    expect(refusal(0)).toMatch('empty')
    expect(refusal(MAX_UPLOAD)).toBeUndefined()
    expect(refusal(MAX_UPLOAD + 1)).toMatch('limit of 250 MiB')
  })
  it('keeps names fit for a header', () => {
    expect(headerName('Fotö ✓.png')).toBe('Fot_ _.png')
  })
  it('says what went wrong', () => {
    expect(failure(413, 'upload exceeds the 250 MiB limit')).toBe('upload exceeds the 250 MiB limit')
    expect(failure(413, '<html>413 Request Entity Too Large</html>')).toMatch('proxy')
    expect(failure(502, '{"code":"daemon_unreachable","message":"tmux-harnessd does not answer"}')).toBe('tmux-harnessd does not answer')
    expect(failure(0, '')).toMatch('connection')
    expect(failure(500, '')).toBe('The upload failed (500).')
  })
  it('knows its prompt again', () => {
    const paths = ['/up/ab_a.png', '/up/cd_b.txt']
    expect(sameUpload('look', '/up/cd_b.txt\nlook', paths)).toBe(true)
    expect(sameUpload('look', '[Image #3] look', paths)).toBe(true)
    expect(sameUpload('', '/up/cd_b.txt', paths)).toBe(true)
    expect(sameUpload('look', 'other', paths)).toBe(false)
  })
  it('leaves out what stands for the images', () => {
    expect(words('[Image #3] look', 1)).toBe('look')
    expect(words('[Image #3][Image #4]\nlook at [Image #4]', 2)).toBe('look at [Image #4]')
    expect(words('[Image #3]', 1)).toBe('')
    expect(words('[Image #3] look')).toBe('[Image #3] look')
    expect(words('[Image #3] [Image #4] look', 1)).toBe('[Image #3] [Image #4] look')
  })
})
