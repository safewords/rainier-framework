import { expect, waitFor } from 'storybook/test'
import { fail, never, ok } from '../../.storybook/kit/mockApi.js'
import ReplayPlayer from './ReplayPlayer.vue'
import { batch, entry } from '../test/fixtures/batches.js'
import { EVENTS, RECORDING, pack } from '../test/fixtures/recording.js'

const piece = (id, replay, content = {}) => batch({ id, kind: 'replay', summary: 'replay /feed' }, [entry('custom', 'replay /feed', 0, null, { content: { kind: 'replay', replay, ...content } })])
const recording = piece('r1', RECORDING, { trigger: 'failed', page: { url: 'https://app.example.com/feed' } })

/** The seconds of a page before something went wrong, played back with its text masked. Arrow keys move it a second at a time. */
export default { title: 'Work/Replay', component: ReplayPlayer, args: { batch: recording } }

const position = (canvas) => canvas.getByRole('slider', { name: 'Position in the replay' })
const at = (canvas) => Number(position(canvas).getAttribute('aria-valuenow'))
const ready = (canvas) => canvas.findByRole('button', { name: 'Play' })

export const Default = {
  async play({ canvas, canvasElement, userEvent }) {
    await ready(canvas)
    await expect(canvasElement.querySelector('iframe')).toHaveAttribute('title', 'The recorded page')
    await expect(canvas.getByText(/recorded because a request failed\./)).toBeVisible()
    await expect(position(canvas)).toHaveAttribute('aria-valuetext', '0µs / 4.00s')
    position(canvas).focus()
    await userEvent.keyboard('{ArrowRight}{ArrowUp}{ArrowLeft}')
    await expect(position(canvas)).toHaveAttribute('aria-valuetext', '1.00s / 4.00s')
    await userEvent.keyboard('{PageUp}')
    await expect(at(canvas)).toBe(4000)
    await userEvent.keyboard('{PageDown}{End}{Home}{ArrowDown}x')
    await expect(at(canvas)).toBe(0)
    const box = position(canvas).getBoundingClientRect()
    await userEvent.pointer({ keys: '[MouseLeft]', target: position(canvas), coords: { clientX: box.left + box.width / 2, clientY: box.top + 4 } })
    await expect(at(canvas)).toBeGreaterThan(1900)
    await expect(at(canvas)).toBeLessThan(2100)
  },
}
export const Playing = {
  async play({ canvas, userEvent }) {
    const play = await ready(canvas)
    await userEvent.click(play)
    await waitFor(() => expect(at(canvas)).toBeGreaterThan(0))
    await userEvent.click(canvas.getByRole('button', { name: 'Pause' }))
    const paused = at(canvas)
    await userEvent.click(canvas.getByRole('button', { name: 'Play' }))
    // Moving while it plays carries on from there, to the end.
    position(canvas).focus()
    await userEvent.keyboard('{End}{ArrowLeft}')
    await waitFor(() => expect(canvas.getByRole('button', { name: 'Play' })).toBeVisible(), { timeout: 4000 })
    await expect(at(canvas)).toBe(4000)
    await expect(paused).toBeLessThan(4000)
    // Pressed at the end, it starts over.
    await userEvent.click(canvas.getByRole('button', { name: 'Play' }))
    await waitFor(() => expect(at(canvas)).toBeLessThan(3000))
  },
}
const later = EVENTS.map((e) => ({ ...e, timestamp: e.timestamp + 3_600_000 })).filter((e) => e.type !== 4)
/** Two pieces an hour apart play as one, without the hour. One piece that was pruned leaves the rest. */
export const Session = {
  args: { batch: null, ids: ['r1', 'r2', 'gone'], title: 'Replay of this session' },
  parameters: {
    api: {
      'GET /_lookout/api/batches/:id': async ({ params }) => {
        if (params.id === 'gone') return fail(404)
        return ok({ data: params.id === 'r1' ? recording : piece('r2', await pack(later), { trigger: 'recording' }) })
      },
    },
  },
  async play({ canvas }) {
    await ready(canvas)
    await expect(canvas.getByText(/the visitor is recorded throughout/)).toBeVisible()
    await expect(Number(position(canvas).getAttribute('aria-valuemax'))).toBeLessThan(10_000)
  },
}
/** From a recorder that says neither why nor how large the page was. */
export const LittleKnown = {
  args: { batch: null, id: 'r3' },
  parameters: { api: { 'GET /_lookout/api/batches/:id': async () => ok({ data: piece('r3', await pack(EVENTS.slice(1))) }) } },
  async play({ canvas }) {
    await ready(canvas)
    await expect(canvas.getByText(/recorded because something went wrong/)).toBeVisible()
  },
}
export const Loading = { args: { batch: null, id: 'r1' }, parameters: { api: { 'GET /_lookout/api/batches/:id': never } } }
export const NothingRecorded = {
  args: { batch: batch({ id: 'r4', kind: 'replay', summary: 'replay /feed' }) },
  async play({ canvas }) {
    await expect(await canvas.findByText('Nothing was recorded.')).toBeVisible()
  },
}
export const Damaged = {
  args: { batch: piece('r5', 'not a recording') },
  async play({ canvas }) {
    await expect(await canvas.findByText('This replay could not be played.')).toBeVisible()
    await expect(canvas.queryByRole('button', { name: 'Try again' })).toBeNull()
  },
}
let broken = true
export const Failed = {
  args: { batch: null, id: 'r1' },
  parameters: { api: { 'GET /_lookout/api/batches/:id': () => (broken ? fail(500) : ok({ data: recording })) } },
  async play({ canvas, userEvent }) {
    broken = true
    await expect(await canvas.findByText('Could not load this replay.')).toBeVisible()
    broken = false
    await userEvent.click(canvas.getByRole('button', { name: 'Try again' }))
    await expect(await ready(canvas)).toBeVisible()
  },
}
