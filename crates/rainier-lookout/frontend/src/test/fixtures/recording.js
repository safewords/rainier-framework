// A session recording as the recorder stores it: rrweb events, masked, gzipped,
// base64. Four seconds of a small page and a pointer crossing it.
const START = 1_760_000_000_000

const element = (id, tagName, attributes, childNodes = []) => ({ id, type: 2, tagName, attributes, childNodes })
const text = (id, textContent) => ({ id, type: 3, textContent })

export const EVENTS = [
  { type: 4, timestamp: START, data: { href: 'https://app.example.com/feed', width: 800, height: 500 } },
  {
    type: 2,
    timestamp: START + 10,
    data: {
      initialOffset: { left: 0, top: 0 },
      node: {
        id: 1,
        type: 0,
        childNodes: [
          { id: 2, type: 1, name: 'html', publicId: '', systemId: '' },
          element(3, 'html', { lang: 'en' }, [
            element(4, 'head', {}, [element(5, 'title', {}, [text(6, 'Feed')])]),
            element(7, 'body', { style: 'margin:40px;font:20px sans-serif;background:#fff;color:#18181b' }, [
              element(8, 'main', {}, [element(9, 'h1', {}, [text(10, '****')]), element(11, 'p', {}, [text(12, '*** ***** ** *****')])]),
            ]),
          ]),
        ],
      },
    },
  },
  { type: 3, timestamp: START + 1000, data: { source: 1, positions: [{ x: 80, y: 60, id: 9, timeOffset: 0 }] } },
  { type: 3, timestamp: START + 2500, data: { source: 1, positions: [{ x: 320, y: 140, id: 11, timeOffset: 0 }] } },
  { type: 3, timestamp: START + 4000, data: { source: 1, positions: [{ x: 400, y: 200, id: 8, timeOffset: 0 }] } },
]

/** Events as an upload carries them. */
export async function pack(events) {
  const stream = new Blob([JSON.stringify(events)]).stream().pipeThrough(new CompressionStream('gzip'))
  const bytes = new Uint8Array(await new Response(stream).arrayBuffer())
  return btoa(String.fromCharCode(...bytes))
}

export const RECORDING = await pack(EVENTS)
