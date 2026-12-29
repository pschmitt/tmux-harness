import { describe, expect, it } from 'vitest'
import { MAX_UPLOAD, attached, failure, headerName, promptText, refusal, sameUpload, sentence, size, words } from './attachment'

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
  it('names the uploads a prompt begins with', () => {
    const up = (name: string) => `/home/u/.cache/tmux-harness/uploads/0ea34a7c9aea98488f71ca80_${name}`
    expect(attached(`${up('clip.mp4')}\nlook at this`)).toEqual({ files: ['clip.mp4'], text: 'look at this' })
    expect(attached(`${up('a_b.txt')} '${up('c.pdf')}'`)).toEqual({ files: ['a_b.txt', 'c.pdf'], text: '' })
    expect(attached(`[Image #3] ${up('clip.mp4')} look`)).toEqual({ files: ['clip.mp4'], text: '[Image #3] look' })
    // Not what the user wrote about, nor another file
    for (const text of [`what is ${up('clip.mp4')}`, '/home/u/notes/uploads/x.mp4 look']) expect(attached(text)).toEqual({ files: [], text })
    expect(promptText(`[Image #3] ${up('clip.mp4')} look`, 1)).toBe('look')
    expect(promptText(up('clip.mp4'))).toBe('clip.mp4')
  })
  it('makes a sentence of a reason', () => {
    expect(sentence('the prompt left the composer')).toBe('The prompt left the composer.')
    expect(sentence('No connection.')).toBe('No connection.')
    expect(sentence()).toBe('')
  })
})
