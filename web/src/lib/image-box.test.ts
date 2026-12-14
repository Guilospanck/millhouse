import { describe, expect, it } from 'vitest'
import { autoOpenTarget, imageBox, imageKey, imageLines, imageHint, projectLine, sentLines, waitsForImage, workLine } from './image-box'
import type { ImagePreview, Ticket } from './types'

// The cases of src/tui/image_box.rs tests.
function preview(exists: boolean): ImagePreview {
  const choices = [
    exists
      ? {
          answer: 'delete and recreate',
          key: 'd',
          steps: ['build the image mh-tc-1:latest (downloads a lot)', 'delete mh-p-bob'],
          keeps: ['branches already pushed'],
          loses: ['everything in /sandbox of mh-p-bob'],
        }
      : { answer: 'build', key: 'y', steps: ['build the image mh-tc-1:latest (downloads a lot)'], keeps: [], loses: [] },
    { answer: 'run without it', key: 'n', steps: ['stop asking for rust'], keeps: ['mh-p-bob as it is'], loses: [] },
  ]
  return {
    project: 'bob',
    sandbox: 'mh-p-bob',
    sandbox_exists: exists,
    needs: [{ id: 'rust', why: 'cargo needs a C linker (cc), which needs root' }],
    image: 'mh-tc-1',
    tag: 'mh-tc-1:latest',
    base: 'claude-code:latest',
    built: false,
    dockerfile: 'FROM claude-code:latest\nUSER root\nRUN apt-get update\nUSER node\n',
    verify: ['cargo --version && cc --version'],
    notes: [],
    answers: choices.map((c) => c.answer),
    choices,
    waiting: ['bob/T-0003'],
    confirm_code: 'c0de1234',
  }
}

describe('image box', () => {
  it('shows the whole Dockerfile and each answer', () => {
    const b = imageBox(preview(false))!
    expect(b.code).toBe('c0de1234')
    const text = imageLines(b).join('\n')
    for (const want of [
      'needs rust: cargo needs a C linker (cc), which needs root',
      'image: mh-tc-1:latest (not built yet), from claude-code:latest',
      'sandbox: mh-p-bob does not exist yet',
      '  FROM claude-code:latest',
      '  USER node',
      'y Build',
      '  1. build the image mh-tc-1:latest (downloads a lot)',
      'n Run without it',
    ]) {
      expect(text).toContain(want)
    }
    expect(imageHint(b)).toBe('y build · n run without it · j/k scroll · esc closes')
    const d = imageLines(imageBox(preview(true))!).join('\n')
    expect(d).toContain('d Delete and recreate')
    expect(d).toContain('  loses: everything in /sandbox of mh-p-bob')
    expect(d).not.toContain('y Build')
    expect(imageBox({ project: 'bob' } as ImagePreview)).toBeNull()
  })

  it('keys send an offered answer, scroll and close', () => {
    let b = imageBox(preview(true))!
    const press = (k: string) => {
      const r = imageKey(b, k)
      b = r.box
      return r.out
    }
    expect(press('y')).toEqual({ kind: 'none' })
    press('j')
    press('j')
    press('k')
    expect(b.scroll).toBe(1)
    expect(press('d')).toEqual({ kind: 'confirm', answer: 'delete and recreate' })
    expect(press('n')).toEqual({ kind: 'confirm', answer: 'run without it' })
    expect(press('Escape')).toEqual({ kind: 'close' })
    b = { ...b, phase: { kind: 'sending', answer: 'run without it' } }
    expect(press('d')).toEqual({ kind: 'none' })
    expect(press('Escape')).toEqual({ kind: 'close' })
    b = { ...b, phase: { kind: 'sent', lines: [] } }
    expect(press('x')).toEqual({ kind: 'close' })
  })

  it('a refused answer says why and is not sent', () => {
    const p = preview(true)
    p.choices[0].refused = 'not now: bob/T-0002 uses mh-p-bob'
    let b = imageBox(p)!
    const r = imageKey(b, 'd')
    b = r.box
    expect(r.out).toEqual({ kind: 'none' })
    expect(b.error).toBe('not now: bob/T-0002 uses mh-p-bob')
    expect(imageLines(b).join('\n')).toContain('  not now: bob/T-0002 uses mh-p-bob')
  })

  it('work lines say the step and how it ended', () => {
    const w = (step: string, running: boolean, error?: string) =>
      workLine({ step, running, image: 'mh-tc-1:latest', ...(error ? { error } : {}) } as never)
    expect(w('build', true)).toBe('building the image mh-tc-1:latest…')
    expect(w('build', false, 'osh may still be working')).toBe(
      'stopped while building the image mh-tc-1:latest: osh may still be working',
    )
    expect(w('done', false)).toBe("done: the sandbox's projects have the image mh-tc-1:latest")
    expect(w('delete', true)).toBe('deleting the sandbox…')
    expect(workLine({ step: 'x' } as never)).toBeNull()
  })

  it('the project line says what the image is doing', () => {
    const needs = { toolchains: [{ id: 'rust', source: 'owner', state: 'needs_image' }] } as never
    expect(projectLine(needs, false)).toEqual({ warn: true, text: '⚠ needs an image' })
    expect(projectLine({ toolchains: [] } as never, false)).toBeNull()
    expect(projectLine({} as never, true)).toEqual({ warn: true, text: '⚠ needs an image' })
    const running = { ...(needs as object), image_work: { step: 'delete', running: true, image: 'i' } } as never
    expect(projectLine(running, false)).toEqual({ warn: false, text: '🧰 deleting the sandbox…' })
    const failed = { ...(needs as object), image_work: { step: 'build', running: false, image: 'i', error: 'e' } } as never
    expect(projectLine(failed, false)).toEqual({ warn: true, text: '⚠ image stopped while building the image i: e' })
    const done = { toolchains: [], image_work: { step: 'done', running: false, image: 'i' } } as never
    expect(projectLine(done, false)).toBeNull()
  })

  it('sent lines tell what happens now', () => {
    expect(sentLines({ done: true, ignored: [{ project: 'bob', ids: ['rust'] }], queued: ['bob/T-0003'] })).toEqual([
      'rust left out of bob (T adds it back)',
      'queued again: bob/T-0003',
    ])
    const l = sentLines({ started: true, answer: 'build', image: 'mh-tc-1:latest' })
    expect(l[0]).toBe('started: build')
    expect(l[1]).toContain('mh-tc-1:latest is being made')
  })

  it('opens by itself once for a shown ticket that waits for an image, never in a session or over a box', () => {
    const t = { id: 'bob/T-0003', project: 'bob', status: 'blocked', blocked_kind: 'toolchain_image' } as Ticket
    expect(waitsForImage(t)).toBe(true)
    const seen = new Set<string>()
    expect(autoOpenTarget([t.id], [t], seen, false, true)).toBeNull()
    expect(autoOpenTarget([t.id], [t], seen, true, false)).toBeNull()
    expect(autoOpenTarget([null, t.id], [t], seen, false, false)).toEqual({ ticket: t.id, project: 'bob' })
    seen.add(t.id)
    expect(autoOpenTarget([t.id], [t], seen, false, false)).toBeNull()
    expect(waitsForImage({ ...t, blocked_kind: 'github_token' })).toBe(false)
  })
})
