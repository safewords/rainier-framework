// A stored recording, back to the events the player wants.

/** Events out of base64 of a gzip, as the recorder uploads them. */
export async function unpack(base64) {
  const binary = atob(base64)
  const bytes = Uint8Array.from(binary, (c) => c.charCodeAt(0))
  const stream = new Blob([bytes]).stream().pipeThrough(new DecompressionStream('gzip'))
  return JSON.parse(await new Response(stream).text())
}

// The longest pause kept between two pieces. A session's pieces are minutes
// or hours apart (the tab hidden, the visitor away) and nothing happened in
// between, so the timeline closes the gap rather than play it.
export const GAP_MS = 1000

const META = 4 // rrweb's EventType.Meta: the page's address and size

/**
 * Several pieces as one recording, in order, the time between them taken out.
 * Each piece starts from a full snapshot, so it plays after any other; one
 * recorded before the recorder kept the page's size with every piece borrows
 * the last size seen.
 */
export function stitch(pieces) {
  const ordered = pieces
    .map((piece) => (Array.isArray(piece) ? piece.filter((e) => typeof e?.timestamp === 'number') : []))
    .filter((piece) => piece.length)
    .map((piece) => piece.sort((a, b) => a.timestamp - b.timestamp))
    .sort((a, b) => a[0].timestamp - b[0].timestamp)
  const out = []
  let meta = null
  let shift = 0
  let end = null // the latest moment played so far; pieces can overlap
  for (const piece of ordered) {
    const start = piece[0].timestamp - shift
    if (end !== null && start - end > GAP_MS) shift += start - end - GAP_MS
    if (piece[0].type !== META && meta) out.push({ ...meta, timestamp: piece[0].timestamp - shift })
    for (const event of piece) {
      if (event.type === META) meta = event
      out.push({ ...event, timestamp: event.timestamp - shift })
    }
    end = Math.max(end ?? -Infinity, piece.at(-1).timestamp - shift)
  }
  return out.sort((a, b) => a.timestamp - b.timestamp)
}
