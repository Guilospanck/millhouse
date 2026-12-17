import { describe, expect, it } from 'vitest'
import { NEEDS_IMAGE_HINT, needsImageHint, armedLines, autoOpenTarget, imageBody, imageBox, imageKey, imageLines, imageHint, imageTyped, projectLine, sentLines, waitsForImage, workLine } from './image-box'
import type { ImagePreview, Ticket } from './types'

// The cases of src/tui/image_box.rs tests.
function preview(exists: boolean): ImagePreview {
  const choices = [
    exists
      ? {
          answer: 'delete and recreate',
          key: 'd',
          steps: ['build the image mh-tc-1:latest (downloads a lot)', 'delete mh-p-bob'],
          blurb: ['Builds a new sandbox image with a C compiler (downloads a lot). Deletes mh-p-bob with everything in it.'],
          keeps: ['branches already pushed'],
          loses: ['everything in /sandbox of mh-p-bob'],
        }
      : {
          answer: 'build',
          key: 'y',
          steps: ['build the image mh-tc-1:latest (downloads a lot)'],
          blurb: ['Builds a new sandbox image with a C compiler (downloads a lot).'],
          keeps: [],
          loses: [],
        },
    { answer: 'run without it', key: 'n', steps: ['stop asking for rust'], blurb: ['Stops asking for rust (T adds it back).'], keeps: ['mh-p-bob as it is'], loses: [] },
  ]
  return {
    project: 'bob',
    sandbox: 'mh-p-bob',
    sandbox_exists: exists,
    summary: "bob's agents need Rust. Rust needs a C compiler, which the standard sandbox does not have.",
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
  it('leads with the decision and each answer and hides the details', () => {
    const b = imageBox(preview(false))!
    expect(b.code).toBe('c0de1234')
    const text = imageLines(b).join('\n')
    for (const want of [
      "bob's agents need Rust. Rust needs a C compiler, which the standard sandbox does not have.",
      'y Build',
      '  Builds a new sandbox image with a C compiler (downloads a lot).',
      'n Run without it',
      '  Stops asking for rust (T adds it back).',
    ]) {
      expect(text).toContain(want)
    }
    // the jargon reason, the Dockerfile, the image and the steps wait for i
    for (const hidden of ['cargo needs a C linker', 'FROM claude-code', 'mh-tc-1:latest', '1. build the image', 'keeps:']) {
      expect(text).not.toContain(hidden)
    }
    expect(imageHint(b)).toBe('y build · n run without it · i details · j/k scroll · esc closes')
    const d = imageLines(imageBox(preview(true))!).join('\n')
    expect(d).toContain('d Delete and recreate')
    expect(d).toContain('  loses: everything in /sandbox of mh-p-bob')
    expect(d).not.toContain('y Build')
    expect(imageBox({ project: 'bob' } as ImagePreview)).toBeNull()
  })

  it('i opens the details in place and hides them again', () => {
    let b = imageBox(preview(false))!
    const closed = imageLines(b)
    const r = imageKey(b, 'i')
    expect(r.out).toEqual({ kind: 'none' })
    b = r.box
    expect(b.details).toBe(true)
    expect(imageHint(b)).toContain('i hide')
    const open = imageLines(b)
    expect(open.slice(0, closed.length)).toEqual(closed)
    const text = open.join('\n')
    for (const want of [
      'image    mh-tc-1:latest (not built yet), from claude-code:latest',
      'sandbox  mh-p-bob does not exist yet',
      'checks   cargo --version && cc --version',
      'Dockerfile',
      '    FROM claude-code:latest',
      '    USER root',
      '    USER node',
      'y Build, step by step',
      '  1. build the image mh-tc-1:latest (downloads a lot)',
      '  keeps: ',
    ]) {
      expect(text).toContain(want)
    }
    b = imageKey(b, 'i').box
    expect(b.details).toBe(false)
    expect(imageLines(b)).toEqual(closed)
    // while the delete is armed i is typed text
    let a = imageBox(preview(true))!
    a = imageKey(a, 'd').box
    a = imageKey(a, 'i').box
    expect(a.details).toBe(false)
    expect(a.phase).toEqual({ kind: 'armed', typed: 'i', wrong: false })
  })

  it('keeps the Dockerfile indent and gives each piece its class', () => {
    const v = preview(false)
    v.dockerfile = '# c\nFROM x\nRUN a \\\n && b\n  USER node\n'
    let b = imageBox(v)!
    b = imageKey(b, 'i').box
    const body = imageBody(b)
    const lines = body.map((l) => l.segs.map((s) => s.text).join(''))
    expect(lines).toContain('     && b')
    expect(lines).toContain('      USER node')
    const from = body[lines.indexOf('    FROM x')]
    expect(from.segs.filter((s) => s.sty === 'keyword').map((s) => s.text)).toEqual(['FROM'])
    const cm = body[lines.indexOf('    # c')]
    expect(cm.segs.filter((s) => s.sty === 'faint').map((s) => s.text)).toEqual(['# c'])
    const and = body[lines.indexOf('     && b')]
    expect(and.segs.filter((s) => s.sty === 'faint').map((s) => s.text)).toEqual(['&&'])
    // a wrapped row hangs under the text, indent kept
    expect(and.hang).toBe(4 + 1 + 2)
  })

  it('an older server without summary or blurb shows the needs and the steps', () => {
    const v = preview(false)
    delete v.summary
    v.choices.forEach((c) => delete c.blurb)
    const text = imageLines(imageBox(v)!).join('\n')
    expect(text).toContain('needs rust: cargo needs a C linker (cc), which needs root')
    expect(text).toContain('  1. build the image mh-tc-1:latest (downloads a lot)')
  })

  it('a stopped move shows its line in the failed colour', () => {
    const v = preview(false)
    v.choices = []
    v.work = { step: 'import', running: false, image: 'i', error: 'the import failed: manifest differs' } as never
    const body = imageBody(imageBox(v)!)
    const last = body[body.length - 1]
    expect(last.segs[last.segs.length - 1].sty).toBe('failed')
    expect(last.segs.map((s) => s.text).join('')).toContain('stopped while unpacking the archive')
    v.work = { step: 'build', running: true, image: 'i' } as never
    const run = imageBody(imageBox(v)!)
    expect(run[run.length - 1].segs[1].sty).toBe('text')
    expect(imageLines(imageBox(v)!).join('\n')).not.toContain('no answer is open now')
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
    expect(press('n')).toEqual({ kind: 'confirm', answer: 'run without it' })
    expect(press('Escape')).toEqual({ kind: 'close' })
    b = { ...b, phase: { kind: 'sending', answer: 'run without it' } }
    expect(press('d')).toEqual({ kind: 'none' })
    expect(press('Escape')).toEqual({ kind: 'close' })
    b = { ...b, phase: { kind: 'sent', lines: [] } }
    expect(press('x')).toEqual({ kind: 'close' })
  })

  it('d only arms the delete and the typed sandbox name confirms it', () => {
    let b = imageBox(preview(true))!
    const press = (k: string) => {
      const r = imageKey(b, k)
      b = r.box
      return r.out
    }
    const type = (s: string) => {
      for (const c of s) press(c)
    }
    // A stray d (the box opens by itself) sends nothing.
    expect(press('d')).toEqual({ kind: 'none' })
    expect(b.phase).toEqual({ kind: 'armed', typed: '', wrong: false })
    expect(imageHint(b)).toBe("type the sandbox's name · esc goes back")
    expect(armedLines(b)).toContain('type mh-p-bob and enter to delete it:')
    type('mh-p-bob')
    expect(imageHint(b)).toBe('enter deletes and recreates · esc goes back')
    for (let i = 0; i < 8; i++) press('Backspace')
    // While armed, the answers' keys are only typed.
    type('n')
    expect(press('Enter')).toEqual({ kind: 'none' })
    expect(b.phase).toEqual({ kind: 'armed', typed: 'n', wrong: true })
    expect(armedLines(b)).toContain('that is not mh-p-bob')
    press('Backspace')
    expect(b.phase).toEqual({ kind: 'armed', typed: '', wrong: false })
    // esc goes back to the answers and does not close.
    type('mh-p')
    expect(press('Escape')).toEqual({ kind: 'none' })
    expect(b.phase).toEqual({ kind: 'choosing' })
    press('d')
    type('mh-p-bob')
    expect(armedLines(b)).toContain('> mh-p-bob')
    expect(press('Enter')).toEqual({ kind: 'confirm', answer: 'delete and recreate' })
    // The web page's text field sets the whole name at once.
    b = imageTyped({ ...b, phase: { kind: 'armed', typed: '', wrong: true } }, 'mh-p-bob')
    expect(b.phase).toEqual({ kind: 'armed', typed: 'mh-p-bob', wrong: false })
    expect(imageTyped(imageBox(preview(true))!, 'x').phase).toEqual({ kind: 'choosing' })
  })

  it('d does not arm without a sandbox name', () => {
    const p = preview(true)
    p.sandbox = ''
    let b = imageBox(p)!
    const r = imageKey(b, 'd')
    b = r.box
    expect(r.out).toEqual({ kind: 'none' })
    expect(b.phase).toEqual({ kind: 'choosing' })
    expect(b.error).not.toBeNull()
    expect(imageKey(b, 'Enter').out).toEqual({ kind: 'none' })
  })

  it('a refused answer says why and is not sent', () => {
    const p = preview(true)
    p.choices[0].refused = 'not now: bob/T-0002 uses mh-p-bob'
    let b = imageBox(p)!
    const r = imageKey(b, 'd')
    b = r.box
    expect(r.out).toEqual({ kind: 'none' })
    expect(b.phase).toEqual({ kind: 'choosing' })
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
    // The steps of build and move.
    expect(w('park', true)).toBe("stopping the sandbox's agents and closing its sessions…")
    expect(w('export', true)).toBe("archiving the sandbox's home on this computer…")
    expect(w('recreate', true)).toBe('creating the sandbox from mh-tc-1:latest…')
    expect(w('import', false, 'the import failed: manifest differs')).toBe(
      'stopped while unpacking the archive into the new sandbox: the import failed: manifest differs',
    )
    expect(w('resume', true)).toBe('starting the stopped agents again…')
  })

  it('y moves at once when the sandbox exists', () => {
    const v = preview(true)
    v.choices.unshift({
      answer: 'build and move',
      key: 'y',
      steps: ['stop every agent of mh-p-bob (bob/T-0002); its open sessions close', 'archive /sandbox of mh-p-bob on this computer and check it'],
      blurb: ['Stops the agents of mh-p-bob, moves its home into mh-p-bob made again from it.'],
      keeps: ['questions waiting for you'],
      loses: ['anything installed outside /sandbox in mh-p-bob (system packages, /tmp)'],
    })
    let b = imageBox(v)!
    expect(imageLines(b).join('\n')).toContain('y Build and move')
    b = imageKey(b, 'i').box
    expect(imageLines(b).join('\n')).toContain('  2. archive /sandbox of mh-p-bob')
    expect(imageHint(b).startsWith('y build and move · d delete and recreate')).toBe(true)
    expect(imageKey(b, 'y').out).toEqual({ kind: 'confirm', answer: 'build and move' })
  })

  it('the project line says what the image is doing', () => {
    const needs = { toolchains: [{ id: 'rust', source: 'owner', state: 'needs_image' }] } as never
    expect(projectLine(needs, false)).toEqual({ warn: true, text: '⚠ needs an image', hint: true })
    expect(projectLine({ toolchains: [] } as never, false)).toBeNull()
    expect(projectLine({} as never, true)).toEqual({ warn: true, text: '⚠ needs an image', hint: true })
    const running = { ...(needs as object), image_work: { step: 'delete', running: true, image: 'i' } } as never
    expect(projectLine(running, false)).toEqual({ warn: false, text: '🧰 deleting the sandbox…', hint: false })
    const failed = { ...(needs as object), image_work: { step: 'build', running: false, image: 'i', error: 'e' } } as never
    expect(projectLine(failed, false)).toEqual({ warn: true, text: '⚠ image stopped while building the image i: e', hint: false })
    const done = { toolchains: [], image_work: { step: 'done', running: false, image: 'i' } } as never
    expect(projectLine(done, false)).toBeNull()
    // the hint is its own row: normal text, the keys apart
    expect(needsImageHint()).toBe('T then b builds it')
    expect(NEEDS_IMAGE_HINT.filter((p) => p.key).map((p) => p.text)).toEqual(['T', 'b'])
  })

  it('sent lines tell what happens now', () => {
    expect(sentLines({ done: true, ignored: [{ project: 'bob', ids: ['rust'] }], queued: ['bob/T-0003'] })).toEqual([
      'rust left out of bob (T adds it back)',
      'queued again: bob/T-0003',
    ])
    const l = sentLines({ started: true, answer: 'build', image: 'mh-tc-1:latest' })
    expect(l[0]).toBe('started: build')
    expect(l[1]).toContain('mh-tc-1:latest is being made')
    expect(sentLines({ started: true, answer: 'build and move', sandbox: 'mh-p-bob', image: 'mh-tc-1:latest' })).toEqual([
      'started: build and move',
      "mh-p-bob's agents stop, its home moves into mh-p-bob made again from mh-tc-1:latest, then they go on where they were; the project shows each step",
    ])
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
