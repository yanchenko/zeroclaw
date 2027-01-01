import assert from "node:assert/strict";
import test, { afterEach, beforeEach } from "node:test";
import React, { createElement } from "react";
import { act, create, type ReactTestInstance, type ReactTestRenderer } from "react-test-renderer";

// The Canvas page's own socket under dashboard sign-in: it stops on the
// session close codes and while a re-auth is pending, reconnects once when the
// session is usable again, reconnects after a gateway reload, retries a socket
// that never opened once, and leaves nothing running after a switch or unmount.

class FakeWebSocket {
  static readonly OPEN = 1;
  static instances: FakeWebSocket[] = [];
  readyState = 0;
  onopen: (() => void) | null = null;
  onclose: ((ev: { code: number }) => void) | null = null;
  onmessage: ((ev: { data: string }) => void) | null = null;
  onerror: (() => void) | null = null;

  constructor(readonly url: string) {
    FakeWebSocket.instances.push(this);
  }

  send(): void {}

  close(): void {
    if (this.readyState < 2) this.readyState = 2;
  }

  open(): void {
    this.readyState = 1;
    this.onopen?.();
  }

  frame(frameId: string, content = frameId, contentType = "text"): void {
    assert.equal(this.readyState, FakeWebSocket.OPEN);
    this.onmessage?.({
      data: JSON.stringify({
        type: "frame",
        canvas_id: decodeURIComponent(this.url.split("/").pop()!),
        frame: { frame_id: frameId, content_type: contentType, content, timestamp: "2027-01-01T00:00:00Z" },
      }),
    });
  }

  acknowledge(): void {
    assert.equal(this.readyState, FakeWebSocket.OPEN);
    this.onmessage?.({
      data: JSON.stringify({ type: "connected", canvas_id: decodeURIComponent(this.url.split("/").pop()!) }),
    });
  }

  serverClose(code: number): void {
    if (this.readyState === 3) return;
    this.readyState = 3;
    this.onclose?.({ code });
  }
}

const location = { protocol: "https:", host: "zc.example", hostname: "zc.example", port: "", pathname: "/canvas", search: "" };
const fakeWindow = Object.assign(new EventTarget(), {
  location,
  setTimeout: (fn: () => void, ms: number) => setTimeout(fn, ms),
  clearTimeout: (id: ReturnType<typeof setTimeout>) => clearTimeout(id),
  setInterval: (fn: () => void, ms: number) => setInterval(fn, ms),
  clearInterval: (id: ReturnType<typeof setInterval>) => clearInterval(id),
});
const fakeDocument = Object.assign(new EventTarget(), { hidden: false, documentElement: {} });
Object.assign(globalThis, {
  window: fakeWindow,
  document: fakeDocument,
  location,
  WebSocket: FakeWebSocket,
  getComputedStyle: () => ({ getPropertyValue: () => "" }),
  React,
});
(globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT =
  true;
function jsonResponse(data: unknown, status = 200): Response {
  return new Response(JSON.stringify(data), {
    status,
    headers: { "Content-Type": "application/json" },
  });
}

const canvasListFetch = async () => jsonResponse({ canvases: ["default", "other"] });
globalThis.fetch = canvasListFetch;

const auth = await import("../lib/auth.ts");
const { default: Canvas } = await import("./Canvas.tsx");

// Canvas reconnects after 1 s; wait past that to prove a retry, or its absence.
const pastRetry = () => act(async () => {
  await new Promise<void>((resolve) => setTimeout(resolve, 1300));
});
const sockets = () => FakeWebSocket.instances.length;
const last = () => {
  const socket = FakeWebSocket.instances[FakeWebSocket.instances.length - 1];
  assert.ok(socket);
  return socket;
};

function countEvents() {
  const counts = { sessionEnded: 0, accessLost: 0, reauth: 0 };
  const offs = (Object.keys(counts) as (keyof typeof counts)[]).map((name) => {
    const handler = () => {
      counts[name] += 1;
    };
    fakeWindow.addEventListener(auth.AUTH_EVENTS[name], handler);
    return () => fakeWindow.removeEventListener(auth.AUTH_EVENTS[name], handler);
  });
  return Object.assign(counts, { stop: () => offs.forEach((off) => off()) });
}

let renderer: ReactTestRenderer | null = null;
async function mountCanvas(): Promise<void> {
  await act(async () => {
    renderer = create(createElement(Canvas));
  });
  assert.equal(sockets(), 1);
  assert.match(last().url, /\/ws\/canvas\/default$/);
}

async function openLast(): Promise<void> {
  await act(async () => last().open());
}

async function resume(): Promise<void> {
  await act(async () => {
    fakeWindow.dispatchEvent(new Event(auth.AUTH_EVENTS.resumed));
  });
}

function connectionBadge(): string {
  assert.ok(renderer);
  return String(renderer.root.findAllByType("span").find((node) =>
    node.children.includes("Connected") || node.children.includes("Disconnected")
  )?.children[0]);
}

function canvasInput(): ReactTestInstance {
  assert.ok(renderer);
  return renderer.root.find((n) => n.type === "input" && n.props.type === "text");
}

async function switchCanvas(id: string): Promise<void> {
  await act(async () => canvasInput().props.onChange({ target: { value: id } }));
  await act(async () => canvasInput().props.onKeyDown({ key: "Enter" }));
}

function canvasButton(label: string): ReactTestInstance {
  assert.ok(renderer);
  return renderer.root.find((n) => n.type === "button" &&
    (n.props.title === label || n.children.includes(label)));
}

async function clickButton(label: string): Promise<void> {
  await act(async () => canvasButton(label).props.onClick());
}

function displayedFrame(): string | undefined {
  assert.ok(renderer);
  return renderer.root.findAllByType("iframe")[0]?.props.srcDoc;
}

function historyCount(): string {
  assert.ok(renderer);
  const heading = renderer.root.findAllByType("div").find((n) => n.children.includes("Frame History"));
  assert.ok(heading);
  return heading.children.join("");
}

async function showTwoFrames(): Promise<void> {
  await mountCanvas();
  await openLast();
  await act(async () => {
    last().frame("first");
    last().frame("second");
  });
  await clickButton("Toggle history");
  assert.match(displayedFrame() ?? "", /second/);
  assert.match(historyCount(), /2/);
}

async function beginDeferredClear() {
  let resolve!: (response: Response) => void;
  const pending = new Promise<Response>((settle) => { resolve = settle; });
  const requests: string[] = [];
  globalThis.fetch = async (input, init) => {
    if (init?.method === "DELETE") {
      requests.push(String(input));
      return pending;
    }
    return canvasListFetch();
  };
  await clickButton("Clear canvas");
  let completion!: Promise<void>;
  await act(async () => {
    completion = canvasButton("Confirm clear").props.onClick();
  });
  assert.equal(requests.length, 1);
  assert.match(requests[0]!, /\/api\/canvas\/default$/);
  return async (status = 200) => {
    await act(async () => {
      resolve(status === 200
        ? jsonResponse({ canvas_id: "default", status: "cleared", save_failed: false })
        : jsonResponse({ error: "clear failed" }, status));
      await completion;
    });
  };
}

beforeEach(() => {
  globalThis.fetch = canvasListFetch;
  FakeWebSocket.instances = [];
  auth.setOidcSession({
    kind: "oidc",
    provider: "oidc.corp",
    principal_id: "principal-a",
    display_name: "Ada",
    admin: true,
    expires_at: 4_102_444_800,
    csrf_token: "csrf-1",
    features: { chat: true, operator_pages: true },
  });
});

afterEach(async () => {
  await act(async () => {
    renderer?.unmount();
  });
  renderer = null;
  auth.markReauthPending(false);
  auth.setOidcSession(null);
});

test("session expiry (4401): no timed retry, one reconnect after re-auth", async () => {
  await mountCanvas();
  await openLast();
  const events = countEvents();
  await act(async () => last().serverClose(4401));
  await pastRetry();
  assert.equal(sockets(), 1);
  assert.equal(events.sessionEnded, 1);
  await resume();
  assert.equal(sockets(), 2);
  assert.match(last().url, /\/ws\/canvas\/default$/);
  await resume();
  await pastRetry();
  assert.equal(sockets(), 2);
  events.stop();
});

test("admin removed (4403): no timed retry, one reconnect once access is back", async () => {
  await mountCanvas();
  await openLast();
  const events = countEvents();
  await act(async () => last().serverClose(4403));
  await pastRetry();
  assert.equal(sockets(), 1);
  assert.equal(events.accessLost, 1);
  await resume();
  assert.equal(sockets(), 2);
  events.stop();
});

test("while a re-auth is pending, a refused upgrade is not retried until the resume", async () => {
  await mountCanvas();
  auth.markReauthPending(true);
  await act(async () => last().serverClose(1006));
  await pastRetry();
  assert.equal(sockets(), 1);
  await resume();
  assert.equal(sockets(), 2);
});

test("a gateway reload (1001) reconnects after a second, with no auth event", async () => {
  await mountCanvas();
  await openLast();
  const events = countEvents();
  await act(async () => last().serverClose(1001));
  assert.equal(sockets(), 1);
  await pastRetry();
  assert.equal(sockets(), 2);
  assert.equal(events.sessionEnded + events.accessLost + events.reauth, 0);
  events.stop();
});

test("a socket that never opened (a refused upgrade) is retried once", async () => {
  await mountCanvas();
  await act(async () => last().serverClose(1006));
  await pastRetry();
  assert.equal(sockets(), 2);
  // The retry is refused too: no third try on a timer.
  await act(async () => last().serverClose(1006));
  await pastRetry();
  assert.equal(sockets(), 2);
});

test("an open socket that drops is left for the Reconnect button, as before", async () => {
  await mountCanvas();
  await openLast();
  assert.equal(connectionBadge(), "Connected");
  await act(async () => last().serverClose(1006));
  assert.equal(connectionBadge(), "Disconnected");
  await pastRetry();
  assert.equal(sockets(), 1);
});

test("a resume while connected opens no second socket", async () => {
  await mountCanvas();
  await openLast();
  await resume();
  assert.equal(sockets(), 1);
});

test("switching canvas replaces the socket, and the old one's close does nothing", async () => {
  await mountCanvas();
  const first = last();
  await act(async () => first.open());
  const events = countEvents();
  await switchCanvas("other");
  assert.equal(sockets(), 2);
  assert.match(last().url, /\/ws\/canvas\/other$/);
  assert.equal(first.readyState, 2);
  await openLast();
  assert.equal(connectionBadge(), "Connected");

  // The closing handshake can finish after the replacement has opened.
  await act(async () => first.serverClose(4401));
  assert.equal(last().readyState, FakeWebSocket.OPEN);
  assert.equal(connectionBadge(), "Connected");
  await pastRetry();
  assert.equal(sockets(), 2);
  assert.equal(events.sessionEnded, 0);
  events.stop();
});

test("reconnecting shows disconnected until the new socket opens", async () => {
  await mountCanvas();
  await openLast();
  assert.equal(connectionBadge(), "Connected");

  assert.ok(renderer);
  const reconnect = renderer.root.find((node) => node.type === "button" && node.props.title === "Reconnect");
  await act(async () => reconnect.props.onClick());
  assert.equal(sockets(), 2);
  assert.equal(connectionBadge(), "Disconnected");
  await openLast();
  assert.equal(connectionBadge(), "Connected");
});

test("unmount closes the socket and cancels a pending reconnect", async () => {
  await mountCanvas();
  await openLast();
  await act(async () => last().serverClose(1001));
  await act(async () => {
    renderer?.unmount();
  });
  renderer = null;
  await pastRetry();
  assert.equal(sockets(), 1);

  // A socket open at unmount is closed, and a later resume reopens nothing.
  FakeWebSocket.instances = [];
  await mountCanvas();
  const open = last();
  await act(async () => open.open());
  await act(async () => {
    renderer?.unmount();
  });
  renderer = null;
  assert.equal(open.readyState, 2);
  await act(async () => open.serverClose(1000));
  await resume();
  await pastRetry();
  assert.equal(sockets(), 1);
});


test("re-entering the active Canvas ID preserves its selected frame and history", async () => {
  await showTwoFrames();
  assert.ok(renderer);
  const firstEntry = renderer.root.find((n) => n.type === "div" && n.children.includes("first"));
  await act(async () => firstEntry.parent!.props.onClick());
  assert.match(displayedFrame() ?? "", /first/);
  await switchCanvas("  default  ");
  assert.match(displayedFrame() ?? "", /first/);
  assert.match(historyCount(), /2/);
  assert.equal(sockets(), 1);
});

test("clicking the active Canvas chip preserves its frame and history", async () => {
  await showTwoFrames();
  await clickButton("default");
  assert.match(displayedFrame() ?? "", /second/);
  assert.match(historyCount(), /2/);
  assert.equal(sockets(), 1);
});

test("a clear response from a previous Canvas cannot erase the active Canvas", async () => {
  await showTwoFrames();
  const finishClear = await beginDeferredClear();
  await act(async () => last().frame("clear-a", "", "clear"));
  assert.equal(displayedFrame(), undefined);
  await clickButton("other");
  await openLast();
  await act(async () => last().frame("other-content"));
  await finishClear();
  assert.match(displayedFrame() ?? "", /other-content/);
  assert.match(historyCount(), /1/);
});

test("switching away and back does not let an old clear response erase the replacement feed", async () => {
  await showTwoFrames();
  const finishClear = await beginDeferredClear();
  await act(async () => last().frame("clear-a", "", "clear"));
  await switchCanvas("other");
  await openLast();
  await switchCanvas("default");
  await openLast();
  // The new connection receives the gateway's current snapshot.
  await act(async () => last().frame("new-snapshot"));
  await finishClear();
  assert.match(displayedFrame() ?? "", /new-snapshot/);
  assert.match(historyCount(), /1/);
});

for (const dropped of [false, true]) {
  test(`a frame rendered after the clear broadcast survives its delayed HTTP response (${dropped ? "disconnected" : "connected"})`, async () => {
    await showTwoFrames();
    const finishClear = await beginDeferredClear();
    await act(async () => last().frame("clear-a", "", "clear"));
    assert.equal(displayedFrame(), undefined);
    await act(async () => last().frame("new-after-clear"));
    if (dropped) await act(async () => last().serverClose(1006));
    await finishClear();
    assert.match(displayedFrame() ?? "", /new-after-clear/);
    assert.match(historyCount(), /1/);
  });
}

for (const snapshot of [false, true]) {
  test(`a clear response after Reconnect respects the replacement feed (${snapshot ? "new snapshot" : "no snapshot"})`, async () => {
    await showTwoFrames();
    const finishClear = await beginDeferredClear();
    // The gateway cleared the store while no socket was subscribed, so the
    // new socket receives either the latest render or no initial frame.
    await clickButton("Reconnect");
    await openLast();
    if (snapshot) {
      await act(async () => last().frame("replacement-snapshot"));
    }
    await finishClear();
    if (snapshot) {
      assert.match(displayedFrame() ?? "", /replacement-snapshot/);
      // Reconnect ordinarily retains locally received history.
      assert.match(historyCount(), /3/);
    } else {
      assert.equal(displayedFrame(), undefined);
      assert.match(historyCount(), /0/);
    }
  });
}

test("clearing while disconnected still empties the displayed frame on HTTP success", async () => {
  await showTwoFrames();
  await act(async () => last().serverClose(1006));
  const finishClear = await beginDeferredClear();
  await finishClear();
  assert.equal(displayedFrame(), undefined);
  assert.match(historyCount(), /0/);
});

test("a clear failure from a previous Canvas does not display an error on the new Canvas", async () => {
  await showTwoFrames();
  const finishClear = await beginDeferredClear();
  await switchCanvas("other");
  await openLast();
  await act(async () => last().frame("other-content"));
  await finishClear(500);
  assert.match(displayedFrame() ?? "", /other-content/);
  assert.ok(renderer);
  assert.equal(renderer.root.findAll((n) => n.props.role === "alert").length, 0);
});


test("a replacement snapshot survives socket loss before the delayed clear response", async () => {
  await showTwoFrames();
  const finishClear = await beginDeferredClear();
  await clickButton("Reconnect");
  // The gateway cleared before the replacement subscribed. It then rendered
  // a new snapshot, sent it before the connected acknowledgement, and lost
  // the socket while the DELETE response was still in flight.
  await openLast();
  await act(async () => {
    last().frame("replacement-after-clear");
    last().acknowledge();
    last().serverClose(1006);
  });
  await finishClear();
  assert.match(displayedFrame() ?? "", /replacement-after-clear/);
  assert.match(historyCount(), /3/);
});

test("a clear started while Reconnect is connecting empties the retained display when no snapshot arrives", async () => {
  await showTwoFrames();
  await clickButton("Reconnect");
  assert.equal(last().readyState, 0);
  const finishClear = await beginDeferredClear();
  // The server clears the store before subscribing this connecting socket:
  // the empty store sends only its connected acknowledgement, not a frame.
  await openLast();
  await act(async () => last().acknowledge());
  await finishClear();
  assert.equal(displayedFrame(), undefined);
  assert.match(historyCount(), /0/);
});
