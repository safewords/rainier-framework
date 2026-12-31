/**
 * WebSockets and server-sent events, for stories: connected at once, silent
 * until the story says something. Nothing leaves the page.
 *
 *     const socket = sockets.at(-1);
 *     socket.receive({ type: 'signed_out' });   // the server speaks
 *     socket.drop();                            // the connection is lost
 *     socket.sent                               // what the app said
 */
export const sockets = [];

class Channel extends EventTarget {
  constructor(url) {
    super();
    this.url = String(url);
    this.readyState = 0;
    this.sent = [];
    sockets.push(this);
    queueMicrotask(() => {
      if (this.readyState !== 0) return;
      this.readyState = 1;
      this.say(new Event('open'));
    });
  }

  say(event) {
    this[`on${event.type}`]?.(event);
    this.dispatchEvent(event);
  }

  /** The server speaks. Objects are sent as JSON. */
  receive(data, type = 'message') {
    this.say(new MessageEvent(type, { data: typeof data === 'string' || data instanceof ArrayBuffer || data instanceof Blob ? data : JSON.stringify(data) }));
  }

  close(code = 1000, reason = '') {
    if (this.readyState === 3) return;
    this.readyState = 3;
    if (this instanceof MockWebSocket) this.say(new CloseEvent('close', { code, reason, wasClean: code === 1000 }));
  }

  drop() {
    this.readyState = 3;
    this.say(new Event('error'));
    if (this instanceof MockWebSocket) this.say(new CloseEvent('close', { code: 1006, wasClean: false }));
  }
}

class MockWebSocket extends Channel {
  static CONNECTING = 0;
  static OPEN = 1;
  static CLOSING = 2;
  static CLOSED = 3;
  CONNECTING = 0;
  OPEN = 1;
  CLOSING = 2;
  CLOSED = 3;
  binaryType = 'blob';
  bufferedAmount = 0;
  protocol = '';
  send(data) {
    this.sent.push(data);
  }
}

class MockEventSource extends Channel {
  static CONNECTING = 0;
  static OPEN = 1;
  static CLOSED = 2;
}

const RealWebSocket = globalThis.WebSocket;

/** Vite's and Vitest's own sockets carry on. */
function socketFor(url, protocols) {
  const { hostname, port, searchParams } = new URL(url, location.href);
  const tooling = protocols === 'vite-hmr' || protocols === 'vite-ping' || searchParams.has('token') || /vitest|__/.test(String(url)) || (hostname === location.hostname && port === location.port && /storybook/.test(String(url)));
  return tooling ? new RealWebSocket(url, protocols) : new MockWebSocket(url);
}

globalThis.WebSocket = new Proxy(MockWebSocket, { construct: (_target, [url, protocols]) => socketFor(url, protocols) });
globalThis.EventSource = MockEventSource;

/** Between stories: nobody is connected. */
export function resetSockets() {
  for (const socket of sockets) socket.readyState = 3;
  sockets.length = 0;
}
