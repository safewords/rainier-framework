import { expect, waitFor } from 'storybook/test'
import { ref } from 'vue'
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
let slow = null
const growing = {
  beforeEach: () => void (slow = null),
  args: { batch: null },
  parameters: {
    api: {
      'GET /_lookout/api/batches/:id': async ({ params }) => {
        if (params.id === 'slow') return new Promise((resolve) => (slow = resolve))
        return ok({ data: params.id === 'r1' ? recording : piece('r2', await pack(later), { trigger: 'recording' }) })
      },
    },
  },
}
const grow = (from, to) => () => ({ components: { ReplayPlayer }, setup: () => ({ ids: ref(from), to }), template: '<button type="button" @click="ids = to">More came</button><ReplayPlayer :ids="ids" />' })
/** The visitor is still there: the next piece joins the end, and what was playing plays on from where it was. */
export const StillGoingOn = {
  ...growing,
  render: grow(['r1'], ['r1', 'r2']),
  async play({ canvas, userEvent }) {
    await userEvent.click(await ready(canvas))
    position(canvas).focus()
    await userEvent.keyboard('{ArrowRight}{ArrowRight}')
    await userEvent.click(canvas.getByRole('button', { name: 'More came' }))
    await waitFor(() => expect(Number(position(canvas).getAttribute('aria-valuemax'))).toBeGreaterThan(4000))
    await expect(canvas.getByRole('button', { name: 'Pause' })).toBeVisible()
    await expect(at(canvas)).toBeGreaterThan(1500)
  },
}
/** An answer that comes after the next question is dropped, whether it is a recording or a failure. */
export const LateAnswer = {
  ...growing,
  render: () => ({ components: { ReplayPlayer }, setup: () => ({ id: ref('slow') }), template: '<button type="button" @click="id = \'r1\'">Another</button><ReplayPlayer :id="id" />' }),
  async play({ canvas, userEvent }) {
    await waitFor(() => expect(slow).not.toBeNull())
    await userEvent.click(canvas.getByRole('button', { name: 'Another' }))
    await ready(canvas)
    slow(ok({ data: piece('slow', await pack(EVENTS.slice(0, 3))) }))
    await new Promise((resolve) => setTimeout(resolve, 100))
    await expect(position(canvas)).toHaveAttribute('aria-valuemax', '4000')
  },
}
export const LateFailure = {
  ...LateAnswer,
  async play({ canvas, userEvent }) {
    await waitFor(() => expect(slow).not.toBeNull())
    await userEvent.click(canvas.getByRole('button', { name: 'Another' }))
    await ready(canvas)
    slow(fail(500))
    await new Promise((resolve) => setTimeout(resolve, 100))
    await expect(canvas.getByRole('button', { name: 'Play' })).toBeVisible()
  },
}
/** Everything in one instant: there is no time to move through. */
export const AnInstant = {
  args: { batch: null, id: 'r6' },
  parameters: { api: { 'GET /_lookout/api/batches/:id': async () => ok({ data: piece('r6', await pack(EVENTS.slice(0, 2).map((e) => ({ ...e, timestamp: EVENTS[0].timestamp })))) }) } },
  async play({ canvas }) {
    await ready(canvas)
    await expect(position(canvas)).toHaveAttribute('aria-valuemax', '0')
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
