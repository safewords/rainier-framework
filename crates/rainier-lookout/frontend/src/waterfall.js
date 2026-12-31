/**
 * The order a waterfall lists entries in: each one after its parent span, with
 * its depth, as `[index, depth]`. An entry whose parent was not kept is a root,
 * and one in a circle of parents is listed at the end rather than lost.
 */
export function tree(entries) {
  const bySpan = new Map()
  entries.forEach((e, i) => e.span_id && bySpan.set(e.span_id, i))
  const children = new Map()
  const roots = []
  entries.forEach((e, i) => {
    const parent = bySpan.get(e.parent_span_id)
    if (parent !== undefined && parent !== i) {
      if (!children.has(parent)) children.set(parent, [])
      children.get(parent).push(i)
    } else {
      roots.push(i)
    }
  })
  const byStart = (a, b) => Date.parse(entries[a].occurred_at) - Date.parse(entries[b].occurred_at)
  roots.sort(byStart)
  for (const list of children.values()) list.sort(byStart)
  const order = []
  const seen = new Set()
  const visit = (i, depth) => {
    seen.add(i)
    order.push([i, depth])
    for (const child of children.get(i) ?? []) if (!seen.has(child)) visit(child, depth + 1)
  }
  for (const i of roots) visit(i, 0)
  entries.forEach((_, i) => seen.has(i) || order.push([i, 0]))
  return order
}
