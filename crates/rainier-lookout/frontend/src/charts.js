// A series from the API (`{ data, forecast }`), or none yet, as the lines a
// chart draws.

const at = (p, v) => ({ t: p.bucket_start, v })
// A bucket nothing ran in has no time to show: it is left out, not drawn as 0.
const busy = (series) => (series ? series.data.filter((p) => p.count > 0) : [])

/** Dashed, from the last real point so the two lines join. */
function forecast(series, from, pick, line) {
  const points = from && series.forecast.length ? [from, ...series.forecast].map((p) => at(p, pick(p))) : []
  return { ...line, dashed: true, points }
}

/** How often, bucket by bucket, and where it is heading. `per` turns a bucket's count into another unit. */
export function countLines(series, { label, ahead = 'Forecast', color, per = 1 }) {
  const pick = (p) => p.count * per
  return [
    { label, color, points: series ? series.data.map((p) => at(p, pick(p))) : [] },
    forecast(series, series?.data.at(-1), pick, { label: ahead, color }),
  ]
}

/**
 * How long: the average, p90, p95 and p99 of each bucket, and where the
 * average is heading. A bucket recorded before histograms were kept has no
 * percentiles, so those lines start where the data does.
 */
export function timeLines(series, { label, ahead = 'Forecast', color = 'indigo', p90 = 'emerald', axis = 'left' }) {
  const percentile = (name, shade) => ({
    label: name,
    color: shade,
    axis,
    points: busy(series).filter((p) => p[`${name}_us`] != null).map((p) => at(p, p[`${name}_us`])),
  })
  const pick = (p) => p.average_us
  return [
    { label, color, axis, points: busy(series).map((p) => at(p, pick(p))) },
    percentile('p90', p90),
    percentile('p95', 'amber'),
    percentile('p99', 'rose'),
    forecast(series, busy(series).at(-1), pick, { label: ahead, color, axis }),
  ]
}

/** The room one label such as "p95" takes, with the space beside it, in pixels. */
const LABEL = 27

/**
 * Labels for marks at `x` pixels along a chart, left to right: each under its own
 * mark, and marks too close for that share one label, under the middle of them.
 */
export function placeLabels(marks, width) {
  const placed = []
  for (const mark of marks) {
    let group = { marks: [mark], x: mark.x }
    let before = placed.at(-1)
    while (before && group.x - before.x < ((group.marks.length + before.marks.length) * LABEL) / 2) {
      placed.pop()
      const all = [...before.marks, ...group.marks]
      group = { marks: all, x: (all[0].x + all.at(-1).x) / 2 }
      before = placed.at(-1)
    }
    placed.push(group)
  }
  return placed.map(({ marks: under, x }) => {
    const half = (under.length * LABEL) / 2
    return { text: under.map((m) => m.name).join(' '), x: Math.max(half, Math.min(width - half, x)) }
  })
}
