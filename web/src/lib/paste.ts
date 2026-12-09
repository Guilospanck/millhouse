import type { paneImage } from './api'
import type { readImage } from './images'

/** The flash while the image goes up (`src/tui/actions.rs`). */
export const UPLOADING = 'uploading the image...'
export const NOT_CONNECTED = "the agent's session is no longer connected"
export const NOT_CONNECTED_YET = "the agent's session is not connected yet"
export const NO_AGENT = 'no agent selected'

/**
 * Keeps a pasted image in the sandbox share and answers the text to type into the pane
 * (its path and a space, as the terminal app's `paste_step`), or the failure text.
 */
export async function pasteImage(
  id: string,
  file: Blob & { name?: string },
  deps: { read: typeof readImage; upload: typeof paneImage },
): Promise<{ type: string } | { error: string }> {
  try {
    const img = await deps.read(file)
    if (typeof img === 'string') return { error: `image paste failed: ${img}` }
    const { name, media_type, data } = img
    const { path } = await deps.upload(id, { name, media_type, data })
    return { type: `${path} ` }
  } catch (e) {
    return { error: `image paste failed: ${e instanceof Error ? e.message : String(e)}` }
  }
}
