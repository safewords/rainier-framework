/**
 * The API, for stories: answers `fetch` from the story's own handlers.
 *
 * Nothing leaves the page. A request no story handles is answered 501, printed,
 * and fails that story in the tests.
 *
 *     parameters: {
 *       api: {
 *         'GET /api/session': () => ok({ authenticated: true }),
 *         'POST /api/things/:id': ({ params, body }) => ok({ id: params.id, ...body }),
 *         'GET /api/slow': never,
 *         'PUT /api/things': () => fail(422, 'Pick another name.', { name: ['Taken'] }),
 *       },
 *     }
 *
 * A key is a method and a path; the host is ignored. A handler is always a
 * function: Storybook deep-merges parameters, and two bodies merged together
 * would be an answer no server sends.
 *
 * Import this first in preview.js, before anything of the app's.
 */

/** @param {unknown} body */
export const ok = (body = null, headers = {}) => ({ status: 200, body, headers });
export const fail = (status, message = 'Something went wrong.', errors = undefined) => ({ status, body: { message, ...(errors ? { errors } : {}) } });
export const raw = (status, body, headers = {}) => ({ status, body, headers });
/** A request that stays open: the loading state. */
export const never = Object.assign(() => null, { holdsOpen: true });
/** The network is down. */
export const offline = Object.assign(() => null, { breaks: true });

const realFetch = globalThis.fetch.bind(globalThis);
let routes = [];
let unhandled = [];
let inFlight = 0;

/** Every request the story made, for a play function to look at. */
export const requests = [];

globalThis.fetch = mockedFetch;
navigator.sendBeacon = (url, body) => {
  requests.push({ method: 'BEACON', path: new URL(url, location.href).pathname, body });
  return true;
};

export function useApi(handlers = {}) {
  routes = Object.entries(handlers).map(([key, handler]) => {
    const [method, path] = key.split(/\s+/);
    if (!path?.startsWith('/')) throw new Error(`parameters.api: "${key}" should read "METHOD /path"`);
    if (typeof handler !== 'function') throw new Error(`parameters.api: "${key}" needs a function, e.g. () => ok({ ... })`);
    return { method: method.toUpperCase(), handler, ...compile(path) };
  });
  unhandled = [];
  requests.length = 0;
  inFlight = 0;
}

export const unhandledRequests = () => [...new Set(unhandled)];

/** Resolves once every request the story made has been answered. */
export async function apiSettled(timeoutMs = 5000) {
  const deadline = Date.now() + timeoutMs;
  let quiet = 0;
  while (quiet < 3 && Date.now() < deadline) {
    await new Promise((resolve) => setTimeout(resolve, 20));
    quiet = inFlight === 0 ? quiet + 1 : 0;
  }
}

function compile(path) {
  const names = [];
  const source = path
    .split('/')
    .map((part) => {
      if (!part.startsWith(':')) return part.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
      names.push(part.slice(1));
      return '([^/]+)';
    })
    .join('/');
  return { names, pattern: new RegExp(`^${source}/?$`) };
}

function findRoute(method, pathname) {
  for (const route of routes) {
    const match = route.method === method && route.pattern.exec(pathname);
    if (match) return { route, params: Object.fromEntries(route.names.map((name, i) => [name, decodeURIComponent(match[i + 1])])) };
  }
  return null;
}

async function mockedFetch(input, init) {
  const request = input instanceof Request && !init ? input : new Request(input, init);
  const url = new URL(request.url);
  const found = findRoute(request.method, url.pathname);

  if (!found) {
    // The page's own modules, fonts and pictures. An API path has no extension.
    const ownFile = url.origin === window.location.origin && request.method === 'GET' && /\.\w+$|^\/(@|node_modules|sb-|__)/.test(url.pathname);
    if (ownFile || !/^https?:$/.test(url.protocol)) return realFetch(input, init);
    const label = `${request.method} ${url.pathname}`;
    unhandled.push(label);
    console.error(`[storybook] nothing mocks ${label}. Add it to this story's parameters.api.`);
    return respond(fail(501, `Not mocked: ${label}`));
  }

  const { route, params } = found;
  const body = await readBody(request);
  requests.push({ method: request.method, path: url.pathname, query: Object.fromEntries(url.searchParams), body });
  if (route.handler.breaks) throw new TypeError('Failed to fetch');
  if (route.handler.holdsOpen) return waitForAbort(request.signal);

  inFlight += 1;
  try {
    return respond((await route.handler({ params, query: Object.fromEntries(url.searchParams), body, url, headers: request.headers })) ?? ok());
  } finally {
    inFlight = Math.max(0, inFlight - 1);
  }
}

function waitForAbort(signal) {
  return new Promise((_resolve, reject) => {
    signal?.addEventListener('abort', () => reject(new DOMException('Aborted', 'AbortError')), { once: true });
  });
}

async function readBody(request) {
  if (request.method === 'GET' || request.method === 'HEAD') return null;
  if (request.headers.get('content-type')?.startsWith('multipart/form-data')) return request.clone().formData();
  const text = await request.clone().text().catch(() => '');
  try {
    return JSON.parse(text);
  } catch {
    return text || null;
  }
}

function respond({ status = 200, body = null, headers = {} }) {
  const empty = body === null || status === 204 || status === 304;
  const binary = body instanceof Blob || body instanceof ArrayBuffer || body instanceof ReadableStream;
  const text = typeof body === 'string';
  return new Response(empty ? null : text || binary ? body : JSON.stringify(body), {
    status,
    headers: { 'Content-Type': text ? 'text/plain' : binary ? 'application/octet-stream' : 'application/json', ...headers },
  });
}
