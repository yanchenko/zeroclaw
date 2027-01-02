import assert from "node:assert/strict";
import test, { afterEach, beforeEach } from "node:test";
import React, { createElement } from "react";
import { act, create, type ReactTestInstance, type ReactTestRenderer } from "react-test-renderer";

// The config explorer for a signed-in account with only Config:Read. The
// gateway refuses every config POST for it, so opening an existing entry must
// not send one: browsing works in both alias tiers, and creating an entry
// still sends its write and shows the refusal.

const location = { protocol: "https:", host: "zc.example", hostname: "zc.example", port: "", pathname: "/config", search: "" };
const fakeWindow = Object.assign(new EventTarget(), {
  location,
  setTimeout: (fn: () => void, ms: number) => setTimeout(fn, ms),
  clearTimeout: (id: ReturnType<typeof setTimeout>) => clearTimeout(id),
});
// The page's editors pull in CodeMirror, which reads the root element's style
// when it is imported.
const fakeDocument = Object.assign(new EventTarget(), {
  hidden: false,
  activeElement: null,
  documentElement: { style: {} },
});
Object.assign(globalThis, { window: fakeWindow, document: fakeDocument, location, React });
(globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT =
  true;

const REFUSAL = "Principal lacks the config grant required for this method";

function section(key: string, shape: "typed_family_map" | "one_tier_alias_map") {
  return {
    key,
    label: key,
    help: "",
    has_picker: true,
    completed: true,
    ready: true,
    group: "Foundation",
    is_quickstart: false,
    shape,
    cost_category: "",
  };
}

const MAP_KEYS: Record<string, string[]> = {
  channels: ["telegram"],
  "channels.telegram": ["main"],
  agents: ["default"],
};

interface Sent {
  method: string;
  path: string;
  body: string | null;
}
let sent: Sent[] = [];
const voiceSection = "providers.speech_to_speech";
const voiceFamily = "gpt_live_subscription";
const voicePrefix = `${voiceSection}.${voiceFamily}.main`;
let voiceCreation: boolean | undefined;
let holdVoiceCreation = false;
let releaseVoiceCreation: (() => void) | undefined;

function respond(path: string, method: string): Response {
  const json = (status: number, body: unknown) =>
    new Response(JSON.stringify(body), { status, headers: { "Content-Type": "application/json" } });
  if (voiceCreation !== undefined) {
    const url = new URL(path, "https://zc.example");
    if (method === "POST" && url.pathname === `/api/config/sections/${voiceSection}/items/${voiceFamily}`) {
      return json(200, { created: voiceCreation, fields_prefix: voicePrefix });
    }
    if (method === "OPTIONS" && url.pathname === "/api/config") return json(200, {});
    if (method !== "GET") return json(403, { error: REFUSAL });
    if (url.pathname === "/api/config/sections") return json(200, { sections: [section(voiceSection, "typed_family_map")] });
    if (url.pathname === `/api/config/sections/${voiceSection}`) return json(200, {
      section: voiceSection, help: "", items: [{ key: voiceFamily, label: "GPT Live Subscription" }],
    });
    if (url.pathname === "/api/config/map-keys") return json(200, { keys: [] });
    if (url.pathname === "/api/config/list") return json(200, { entries: [
      { path: `${voicePrefix}.model`, kind: "enum", type_hint: "GptLiveSubscriptionModel", value: "gpt-live-1.1-codex", populated: true, is_secret: false, enum_variants: ["gpt-live-1.1-codex"] },
      { path: `${voicePrefix}.auth_profile`, kind: "string", type_hint: "Option<String>", populated: false, is_secret: false },
    ] });
    if (url.pathname === "/api/config/oauth-profiles") return json(200, { profiles: ["openai-codex:default"] });
    if (url.pathname === "/api/config/drift") return json(200, { drifted: [] });
    return json(200, {});
  }
  // The gateway's config route gate: a read-only session may not POST.
  if (method !== "GET") return json(403, { error: REFUSAL });
  const url = new URL(path, "https://zc.example");
  switch (url.pathname) {
    case "/api/config/sections":
      return json(200, {
        sections: [section("channels", "typed_family_map"), section("agents", "one_tier_alias_map")],
      });
    case "/api/config/sections/channels":
      return json(200, {
        section: "channels",
        help: "",
        items: [{ key: "telegram", label: "Telegram", badge: "configured" }],
      });
    case "/api/config/sections/agents":
      return json(200, {
        section: "agents",
        help: "",
        items: [{ key: "default", label: "default", badge: "configured" }],
      });
    case "/api/config/map-keys": {
      const mapPath = url.searchParams.get("path") ?? "";
      return json(200, { path: mapPath, keys: MAP_KEYS[mapPath] ?? [] });
    }
    case "/api/config/list":
      return json(200, { entries: [] });
    case "/api/config/drift":
      return json(200, { drifted: [] });
    default:
      return json(200, {});
  }
}

globalThis.fetch = async (input, init) => {
  const path = typeof input === "string" ? input : input instanceof URL ? input.toString() : input.url;
  const method = (init?.method ?? "GET").toUpperCase();
  sent.push({ method, path, body: typeof init?.body === "string" ? init.body : null });
  if (holdVoiceCreation && method === "POST" && path === `/api/config/sections/${voiceSection}/items/${voiceFamily}`) {
    await new Promise<void>(resolve => { releaseVoiceCreation = resolve; });
  }
  return respond(path, method);
};

const auth = await import("../lib/auth.ts");
const { default: Config } = await import("./Config.tsx");
const { ConfigDraftProvider } = await import("../lib/draftStore.tsx");
const { MemoryRouter, Route, Routes, useLocation } = await import("react-router-dom");

let here = "";
function Where() {
  here = useLocation().pathname;
  return null;
}

let renderer: ReactTestRenderer | null = null;

async function settle(): Promise<void> {
  for (let i = 0; i < 10; i += 1) {
    await act(async () => {
      await new Promise<void>((resolve) => setTimeout(resolve, 0));
    });
  }
}

async function mountAt(path: string): Promise<ReactTestInstance> {
  await act(async () => {
    renderer = create(
      createElement(
        MemoryRouter,
        { initialEntries: [path] },
        createElement(Where),
        createElement(ConfigDraftProvider, { children: createElement(
          Routes,
          null,
          createElement(Route, { path: "/config/:section", element: createElement(Config) }),
          createElement(Route, { path: "/config/:section/:type", element: createElement(Config) }),
          createElement(Route, { path: "/config/:section/:type/:alias", element: createElement(Config) }),
        ) }),
      ),
    );
  });
  await settle();
  assert.ok(renderer);
  return renderer.root;
}

function textOf(node: ReactTestInstance | string): string {
  return typeof node === "string" ? node : node.children.map(textOf).join("");
}

function component(root: ReactTestInstance, name: string, props: Record<string, unknown> = {}): ReactTestInstance {
  const found = root.findAll(
    (n) =>
      typeof n.type === "function" &&
      n.type.name === name &&
      Object.entries(props).every(([key, value]) => n.props[key] === value),
  );
  assert.equal(found.length, 1, `exactly one ${name} ${JSON.stringify(props)}`);
  return found[0]!;
}

async function click(button: ReactTestInstance): Promise<void> {
  await act(async () => {
    button.props.onClick();
  });
  await settle();
}

async function openAliasRow(root: ReactTestInstance, alias: string): Promise<void> {
  await click(component(root, "AliasRow", { alias }).findAllByType("button")[0]!);
}

async function addAlias(root: ReactTestInstance, alias: string): Promise<void> {
  const input = component(root, "AliasListView").findByType("input");
  await act(async () => {
    input.props.onChange({ target: { value: alias } });
  });
  await act(async () => {
    component(root, "AliasListView").findByType("input").props.onKeyDown({ key: "Enter" });
  });
  await settle();
}

const writes = () => sent.filter((request) => request.method !== "GET");

beforeEach(() => {
  sent = [];
  here = "";
  voiceCreation = undefined;
  holdVoiceCreation = false;
  releaseVoiceCreation = undefined;
  auth.setOidcSession({
    kind: "oidc",
    provider: "oidc.corp",
    principal_id: "principal-reader",
    display_name: "Reader",
    admin: false,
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
  auth.setOidcSession(null);
});

test("a read-only account opens an existing channel from the overview without a write", async () => {
  const root = await mountAt("/config/channels");
  const telegram = component(root, "ConfiguredOnlyPicker")
    .findAllByType("button")
    .find((button) => textOf(button).includes("Telegram"));
  assert.ok(telegram, "the overview lists the configured channel type");
  await click(telegram);
  assert.equal(here, "/config/channels/telegram");

  await openAliasRow(component(renderer!.root, "AliasListView"), "main");
  assert.deepEqual(writes(), []);
  assert.equal(textOf(renderer!.root).includes(REFUSAL), false);
  assert.equal(here, "/config/channels/telegram/main");
});

test("a read-only account opens an existing agent (one-tier alias) without a write", async () => {
  const root = await mountAt("/config/agents");
  await openAliasRow(component(root, "AliasListView"), "default");
  assert.deepEqual(writes(), []);
  assert.equal(textOf(renderer!.root).includes(REFUSAL), false);
  assert.equal(here, "/config/agents/default");
});

test("creating a channel alias still sends its write, and the refusal is shown", async () => {
  const root = await mountAt("/config/channels/telegram");
  await addAlias(root, "backup");
  assert.deepEqual(writes().map(({ method, path, body }) => ({ method, path, body })), [
    {
      method: "POST",
      path: "/api/config/sections/channels/items/telegram",
      body: JSON.stringify({ alias: "backup" }),
    },
  ]);
  assert.equal(here, "/config/channels/telegram");
  assert.ok(textOf(renderer!.root).includes(REFUSAL), "the gateway's refusal is shown");
});

test("creating an agent still sends its write, and the refusal is shown", async () => {
  const root = await mountAt("/config/agents");
  await addAlias(root, "helper");
  assert.deepEqual(writes().map(({ method, path }) => ({ method, path })), [
    { method: "POST", path: "/api/config/sections/agents/items/helper" },
  ]);
  assert.equal(here, "/config/agents");
  assert.ok(textOf(renderer!.root).includes(REFUSAL), "the gateway's refusal is shown");
});

for (const created of [true, false]) {
  test(`the alias list suggests an account only when the gateway reports created=${created}`, async () => {
    voiceCreation = created;
    auth.setOidcSession({
      ...auth.getOidcSession()!, admin: true, principal_id: "operator", display_name: "Operator",
    });
    const root = await mountAt(`/config/${voiceSection}/${voiceFamily}`);
    await addAlias(root, "main");
    assert.equal(here, `/config/${voiceSection}/${voiceFamily}/main`);
    const profile = renderer!.root.findByProps({ id: `${voicePrefix}.auth_profile` });
    assert.match(textOf(profile), created ? /openai-codex:default/ : /Select OAuth profile/);
    assert.equal(sent.filter(r => r.method === "PATCH").length, 0);
  });
}

async function submitVoiceDialog(root: ReactTestInstance) {
  const add = component(root, "SectionNavigator").findAllByType("button")
    .find(button => String(button.props.title ?? "").includes(voiceSection));
  assert.ok(add);
  await click(add);
  const picker = component(renderer!.root, "AddEntityDialog").findAllByType("button")
    .find(button => textOf(button).includes("GPT Live Subscription"));
  assert.ok(picker);
  await click(picker);
  const dialog = component(renderer!.root, "AddEntityDialog");
  const input = dialog.findByType("input");
  await act(async () => { input.props.onChange({ target: { value: "main" } }); });
  await act(async () => { dialog.findByType("input").props.onKeyDown({ key: "Enter" }); });
  await settle();
}

async function finishVoiceCreation() {
  assert.ok(releaseVoiceCreation, "the original creation request is pending");
  await act(async () => { releaseVoiceCreation?.(); });
  await settle();
}

test("the navigator Add dialog forwards the actual creation receipt to the voice subscription form", async () => {
  voiceCreation = true;
  auth.setOidcSession({
    ...auth.getOidcSession()!, admin: true, principal_id: "operator", display_name: "Operator",
  });
  await submitVoiceDialog(await mountAt(`/config/${voiceSection}`));
  assert.equal(here, `/config/${voiceSection}/${voiceFamily}/main`);
  assert.match(textOf(renderer!.root.findByProps({ id: `${voicePrefix}.auth_profile` })), /openai-codex:default/);
  assert.equal(sent.filter(r => r.method === "PATCH").length, 0);
});

test("closing the Add dialog before its creation response cannot stage an account or reopen the form", async () => {
  voiceCreation = true;
  holdVoiceCreation = true;
  auth.setOidcSession({ ...auth.getOidcSession()!, admin: true, principal_id: "operator" });
  await submitVoiceDialog(await mountAt(`/config/${voiceSection}`));
  const dialog = component(renderer!.root, "AddEntityDialog");
  // The submitted alias/type belong to this request until it settles;
  // closing remains the explicit cancellation affordance.
  assert.equal(dialog.findByType("input").props.disabled, true);
  const changeType = dialog.findAllByType("button")
    .find(button => textOf(button).includes(voiceFamily));
  assert.ok(changeType);
  assert.equal(changeType.props.disabled, true);
  const close = dialog.findByProps({ "aria-label": "Close" });
  await click(close);
  assert.equal(here, `/config/${voiceSection}`);
  await finishVoiceCreation();
  assert.equal(here, `/config/${voiceSection}`);
  assert.ok(!textOf(renderer!.root).includes("openai-codex:default"));
  assert.equal(sent.filter(r => r.method === "PATCH").length, 0);
});

test("a creation receipt from a previous operator cannot stage a profile for their replacement", async () => {
  voiceCreation = true;
  holdVoiceCreation = true;
  auth.setOidcSession({ ...auth.getOidcSession()!, admin: true, principal_id: "operator-old" });
  await addAlias(await mountAt(`/config/${voiceSection}/${voiceFamily}`), "main");
  await act(async () => {
    auth.setOidcSession({ ...auth.getOidcSession()!, principal_id: "operator-new", csrf_token: "csrf-new" });
  });
  await finishVoiceCreation();
  const profile = renderer!.root.findByProps({ id: `${voicePrefix}.auth_profile` });
  assert.match(textOf(profile), /Select OAuth profile/);
  assert.equal(sent.filter(r => r.method === "PATCH").length, 0);
});

test("leaving the alias list while creation is pending revokes the automatic suggestion", async () => {
  voiceCreation = true;
  holdVoiceCreation = true;
  auth.setOidcSession({ ...auth.getOidcSession()!, admin: true, principal_id: "operator" });
  await addAlias(await mountAt(`/config/${voiceSection}/${voiceFamily}`), "main");
  const back = component(renderer!.root, "AliasListView").findAllByType("button")
    .find(button => textOf(button).trim() === "Back");
  assert.ok(back);
  await click(back);
  assert.equal(here, `/config/${voiceSection}`);
  await finishVoiceCreation();
  assert.ok(!textOf(renderer!.root).includes("openai-codex:default"));
  assert.equal(sent.filter(r => r.method === "PATCH").length, 0);
});
