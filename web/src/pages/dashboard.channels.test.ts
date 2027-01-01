import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import React, { createElement } from "react";
import { act, create, type ReactTestRenderer } from "react-test-renderer";
import { MemoryRouter } from "react-router-dom";

const location = new URL("https://zc.example/?tab=channels");
const intervals = new Map<number, { run: () => void; ms: number }>();
let nextInterval = 0;
const fakeDocument = Object.assign(new EventTarget(), {
  hidden: false,
  documentElement: { style: {} },
});
Object.assign(globalThis, {
  React,
  location,
  IS_REACT_ACT_ENVIRONMENT: true,
  window: Object.assign(new EventTarget(), {
    location,
    setInterval(run: () => void, ms: number) {
      const id = ++nextInterval;
      intervals.set(id, { run, ms });
      return id;
    },
    clearInterval(id: number) { intervals.delete(id); },
  }),
  document: fakeDocument,
});
const { default: Dashboard } = await import("./Dashboard.tsx");

function channel(alias: string, enabled = true, health = "healthy") {
  return {
    name: `webhook.${alias}`, type: "webhook", alias, owning_agent: "test",
    enabled, compiled: true,
    status: !enabled ? "inactive" : health === "healthy" ? "active" : health === "down" ? "error" : "unknown",
    health: enabled ? health : "degraded", message_count: 0, last_message_at: null,
  };
}

async function mountDashboard(
  context: TestContext,
  channels: () => Response | Promise<Response>,
  patch?: (ops: { path: string; value: boolean }[]) => Response,
) {
  let loads = 0;
  let stream: ReadableStreamDefaultController<Uint8Array> | undefined;
  context.mock.method(globalThis, "fetch", async (input: string, init?: RequestInit) => {
    switch (new URL(input, location).pathname) {
      case "/api/events":
        return new Response(new ReadableStream({ start(c) { stream = c; } }));
      case "/api/channels":
        loads++;
        return channels();
      case "/api/config":
        assert.equal(init?.method, "PATCH");
        assert.ok(patch);
        return patch(JSON.parse(String(init.body)));
      case "/api/cost": return Response.json({ cost: {} });
      default: return Response.json({});
    }
  });

  let view!: ReactTestRenderer;
  context.after(async () => {
    await act(async () => view.unmount());
    stream?.close();
    fakeDocument.hidden = false;
    assert.equal(intervals.size, 0, "unmount stops polling");
  });
  await act(async () => {
    view = create(
      createElement(MemoryRouter, { initialEntries: ["/?tab=channels"] }, createElement(Dashboard)),
    );
  });
  return { view, loads: () => loads };
}

async function tick() {
  await act(async () => {
    for (const { run, ms } of [...intervals.values()]) {
      if (ms === 5000) run();
    }
  });
}

function hasText(view: ReactTestRenderer, text: string) {
  return view.root.findAll((node) =>
    node.children.some((child) => typeof child === "string" && child.includes(text)),
  ).length > 0;
}

test("Channels follows current gateway status, pauses when hidden and catches up on return", async (context) => {
  let current = channel("one");
  const { view, loads } = await mountDashboard(context, () => Response.json({ channels: [current] }));

  assert.ok(hasText(view, "healthy"));
  assert.equal(loads(), 1);

  // Listener health changes independently of web configuration.
  current = channel("one", true, "down");
  await tick();
  assert.ok(hasText(view, "down"), "visible card updates without changing tabs");

  fakeDocument.hidden = true;
  current = channel("one", true, "degraded");
  const hiddenLoads = loads();
  await tick();
  assert.equal(loads(), hiddenLoads);
  assert.ok(hasText(view, "down"));

  fakeDocument.hidden = false;
  await act(async () => { fakeDocument.dispatchEvent(new Event("visibilitychange")); });
  assert.equal(loads(), hiddenLoads + 1);
  assert.ok(hasText(view, "degraded"));
});

test("Channels recovers from a failed first read and a failed refresh", async (context) => {
  let fail = true;
  const { view } = await mountDashboard(context, () =>
    fail ? new Response(null, { status: 500 }) : Response.json({ channels: [channel("one")] }),
  );
  assert.ok(hasText(view, "API 500"));

  fail = false;
  await tick();
  assert.ok(hasText(view, "webhook.one"));
  assert.equal(hasText(view, "API 500"), false);

  fail = true;
  await tick();
  assert.ok(hasText(view, "API 500"));
  fail = false;
  await tick();
  assert.ok(hasText(view, "webhook.one"));
  assert.equal(hasText(view, "API 500"), false);
});

test("Channels refreshes after each completed toggle instead of joining a pre-mutation GET", async (context) => {
  const enabled = { one: true, two: true };
  const list = () => Response.json({ channels: [
    channel("one", enabled.one),
    channel("two", enabled.two),
  ] });
  let finishOld!: () => void;
  let holdNext = false;
  const { view, loads } = await mountDashboard(context, () => {
    const snapshot = list();
    if (holdNext) {
      holdNext = false;
      return new Promise<Response>((resolve) => {
        finishOld = () => resolve(snapshot);
      });
    }
    return snapshot;
  }, (ops) => {
    assert.equal(ops.length, 1);
    const [op] = ops;
    assert.ok(op);
    const alias = op.path.split(".")[2] as keyof typeof enabled;
    assert.ok(alias in enabled);
    enabled[alias] = op.value;
    return Response.json({ saved: true });
  });
  const toggles = () => view.root.findAllByType("button").filter((node) =>
    typeof node.props["aria-pressed"] === "boolean",
  );

  assert.deepEqual(toggles().map((button) => button.props["aria-pressed"]), [true, true]);

  // Both cards are visible. A slow read following the first successful PATCH
  // must not be reused by the second successful PATCH.
  holdNext = true;
  const first = toggles()[0];
  assert.ok(first);
  await act(async () => first.props.onClick());
  assert.equal(loads(), 2);
  await tick();
  assert.equal(loads(), 2, "concurrent poll shares the pending read");
  const second = toggles()[1];
  assert.ok(second);
  await act(async () => second.props.onClick());
  assert.equal(loads(), 3, "second toggle needs a fresh list");
  assert.deepEqual(toggles().map((button) => button.props["aria-pressed"]), [false, false]);
  await act(async () => finishOld());
  assert.deepEqual(toggles().map((button) => button.props["aria-pressed"]), [false, false]);
});
