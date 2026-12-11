// A dialog takes the focus when it opens and gives it back to where it came from when it closes.

const FIRST = 'input:not([disabled]), select:not([disabled]), textarea:not([disabled]), button:not([disabled]), [tabindex]:not([tabindex="-1"])'

interface Focusable {
  focus: () => void
  isConnected?: boolean
}
interface Scope extends Focusable {
  querySelector: (s: string) => Focusable | null
}

let restoring = false

/**
 * True while a closing dialog gives the focus back. The page's parts select themselves when
 * the focus comes into them; this focus is not the owner choosing a part, and what the
 * dialog did (a jump to a ticket, a session) may have selected another one.
 */
export function restoringFocus(): boolean {
  return restoring
}

/** Svelte action: focus the first control of `node` (else `node` itself); on destroy, focus what had it before. */
export function dialogFocus(node: Scope, active: () => Focusable | null = () => document.activeElement as Focusable | null) {
  const before = active()
  ;(node.querySelector(FIRST) ?? node).focus()
  return {
    destroy() {
      if (!before || before.isConnected === false) return
      restoring = true
      try {
        before.focus()
      } finally {
        restoring = false
      }
    },
  }
}
