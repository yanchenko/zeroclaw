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
  setInterval, clearInterval,
});
// The page's editors pull in CodeMirror, which reads the root element's style
// when it is imported.
const fakeDocument = Object.assign(new EventTarget(), {
  hidden: false,
  activeElement: null,
  documentElement: { style: {} },
});
const stored = new Map<string,string>();
const storage = {getItem:(key:string)=>stored.get(key)??null,setItem:(key:string,value:string)=>stored.set(key,value),removeItem:(key:string)=>stored.delete(key)};
Object.assign(globalThis, { window: fakeWindow, document: fakeDocument, location, React, localStorage:storage, sessionStorage:storage });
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
  channels: ["telegram", "telegram_account"],
  "channels.telegram": ["main"],
  "channels.telegram_account": ["personal"],
  agents: ["default"],
  "providers.models": ["openai"],
  "providers.models.openai": ["default"],
};

interface Sent {
  method: string;
  path: string;
  body: string | null;
}
let sent: Sent[] = [];
let nativeLibrary = "/trusted/libtdjson.dylib";
let accountEnrolled = true;
let installedDefault: string | undefined;
let pairedOperator = false;
let configuredVoice = 'gpt_live_subscription.personal';
let providerPending = false;
let telegramListCount = 0;
let failTelegramList: number | null = null;
const voiceSection = "providers.speech_to_speech";
const voiceFamily = "gpt_live_subscription";
const voicePrefix = `${voiceSection}.${voiceFamily}.main`;
let voiceCreation: boolean | undefined;
let holdVoiceCreation = false;
let releaseVoiceCreation: (() => void) | undefined;

function respond(path: string, method: string, rawBody: string | null): Response {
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
  if (method !== "GET") {
    if (pairedOperator && path === "/api/telegram-account/onboarding/voice-provider/preview") {
      const body=JSON.parse(rawBody!);
      assert.equal(body.alias,"personal");
      return json(200,{provider:body.provider,confirmation:"paired-fixture",retain_voice:true,available:true});
    }
    if (pairedOperator && path === "/api/telegram-account/onboarding/voice-provider/save") {
      const body=JSON.parse(rawBody!);
      assert.deepEqual(body,{alias:"personal",provider:"grok_live_subscription.personal",confirmation:"paired-fixture"});
      configuredVoice=body.provider;providerPending=true;
      return new Response(null,{status:204});
    }
    return json(403, { error: REFUSAL });
  }
  const url = new URL(path, "https://zc.example");
  switch (url.pathname) {
    case "/api/config/sections":
      return json(200, {
        sections: [section("channels", "typed_family_map"), section("agents", "one_tier_alias_map"), section("providers.models", "typed_family_map")],
      });
    case "/api/config/sections/channels":
      return json(200, {
        section: "channels",
        help: "",
        items: [
          { key: "telegram", label: "Telegram", badge: "configured" },
          { key: "telegram_account", label: "Telegram Account", badge: "configured" },
        ],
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
    case "/api/config/delete-plan":
      return json(200, {
        path: url.searchParams.get("path"), key: url.searchParams.get("key"),
        allowed: true, blockers: [], scrubs: [], cascades_owned_state: false,
      });
    case "/api/config/list": {
      const prefix = url.searchParams.get("prefix");
      if (prefix === "channels.telegram_account.personal") {
        if (++telegramListCount === failTelegramList) return json(503, { error: "Fixture fields unavailable" });
        return json(200, {
          entries: [
            {path: `${prefix}.enabled`,category:"channels",kind:"boolean",type_hint:"bool",value:"false",populated:true,is_secret:false,tab:"Behavior"},
            {path: `${prefix}.voice_provider`,category:"channels",kind:"alias-ref",type_hint:"SpeechToSpeechProviderRef",alias_source:"speech_to_speech_providers",value:configuredVoice,populated:true,is_secret:false,tab:"Behavior"},
            ...Object.entries({
              account_generation: accountEnrolled ? "1820981033123" : "0",
              api_id: accountEnrolled ? "98765" : "0", self_id: accountEnrolled ? "11" : "0",
            }).map(([name, value]) => ({
              path: `${prefix}.${name}`, category: "channels", kind: "integer",
              type_hint: name === "api_id" ? "i32" : "u64", value, populated: true, is_secret: false, tab: "Connection",
            })),
            ...Object.entries({
              native_library: nativeLibrary, state_directory: accountEnrolled ? "/private/telegram" : "", web_vault: accountEnrolled ? "local" : "<unset>",
            }).map(([name, value]) => ({
              path: `${prefix}.${name}`, category: "channels", kind: "string",
              type_hint: name === "web_vault" ? "Option<String>" : "String", value, populated: Boolean(value), is_secret: false, tab: "Connection",
              ...(name === "native_library" && installedDefault ? { effective_default: installedDefault } : {}),
            })),
          ],
        });
      }
      return json(200, { entries: [] });
    }
    case "/api/config/resolve-alias-source":
      return json(200,{values:["gpt_live_subscription.personal","grok_live_subscription.personal"]});
    case "/api/telegram-account/onboarding/status":
      if (pairedOperator) return json(200,{
        phase:"connected",alias:"personal",setup_id:null,prompt:null,prompt_id:null,qr_matrix:null,
        candidate:{alias:"personal",agent:"agent",self_id:11,owner_id:42,owner_chat_id:42},
        verified_identity:null,chat_allowed:true,proactive_text_allowed:false,channel_enabled:true,
        voice_provider:configuredVoice,voice_requested:true,voice_allowed:!providerPending,
        voice_available:!providerPending,voice_restart_required:providerPending,voice_eligible:true,
      });
      return json(403, { error: REFUSAL });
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
  return respond(path, method, typeof init?.body === 'string' ? init.body : null);
};

const auth = await import("../lib/auth.ts");
const { default: Config } = await import("./Config.tsx");
const { ConfigDraftProvider } = await import("../lib/draftStore.tsx");
const { setLocale } = await import("../lib/i18n.ts");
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

const writes = () => sent.filter((request) => request.method !== "GET" && request.method !== "OPTIONS");

beforeEach(() => {
  sent = [];
  nativeLibrary = "/trusted/libtdjson.dylib";
  accountEnrolled = true;
  installedDefault = undefined;
  pairedOperator = false;
  configuredVoice = "gpt_live_subscription.personal";
  providerPending = false;
  telegramListCount = 0;
  failTelegramList = null;
  stored.clear();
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
  setLocale("en");
  voiceCreation = undefined;
  holdVoiceCreation = false;
  releaseVoiceCreation = undefined;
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

test("Telegram Account keeps Behavior, Bind identity and read-only native diagnostics without extra setup tabs", async () => {
  const root = await mountAt("/config/channels/telegram_account/personal");
  const tabs = root.findAllByProps({ role: "tab" }).map(tab => textOf(tab));
  assert.ok(tabs.includes("Bind identity"));
  assert.ok(tabs.includes("Behavior"));
  assert.equal(tabs.includes("Credentials"), false);
  assert.equal(tabs.includes("Access"), false);
  assert.ok(tabs.includes("Native status"));
  assert.equal(tabs.includes("Connection"), false);
  assert.equal(root.findAllByProps({ id: "channels.telegram_account.personal.native_library" }).length, 0);
  assert.equal(root.findAllByProps({ id: "channels.telegram_account.personal.voice_provider" }).length, 0, "provider change cannot use generic Config save/form");
  assert.deepEqual(writes(), []);
});

test("paired Telegram Behavior mounts exactly one provider selector and commits through the paired Save only", async () => {
  pairedOperator=true;
  auth.setOidcSession(null);
  auth.setToken("paired-fixture");
  const root=await mountAt("/config/channels/telegram_account/personal");
  const behaviorOrder = root.findAll(node =>
    (node.type === "h2" && textOf(node) === "Contact and messaging") ||
    (node.type === "button" && textOf(node) === "Save")
  ).map(node => textOf(node));
  assert.deepEqual(behaviorOrder, ["Contact and messaging", "Save"], "Behavior's save bar follows all settings");
  assert.ok(root.findAllByType("p").some(node => textOf(node) === "Agent: agent"));
  assert.equal(root.findAllByType("summary").some(node => textOf(node) === "Identity details"), false);
  const selector=root.findAllByProps({role:"combobox","aria-label":"Voice Provider"});
  assert.equal(selector.length,1);
  assert.equal(root.findAllByProps({id:"channels.telegram_account.personal.voice_provider"}).length,0);
  assert.equal(root.findByProps({role:"switch","aria-label":"Text chat"}).props["aria-checked"],true);
  assert.deepEqual(writes(),[]);
  await click(selector[0]!);
  const option=root.findAllByProps({role:"option"}).find(n=>textOf(n)==="grok_live_subscription.personal");
  await click(option!);
  assert.deepEqual(writes().map(({path,body})=>({path,body:JSON.parse(body!)})),[
    {path:"/api/telegram-account/onboarding/voice-provider/preview",body:{alias:"personal",provider:"grok_live_subscription.personal"}},
  ]);
  const save=root.findAllByType("button").find(n=>textOf(n)==="Save voice provider");
  await click(save!);
  assert.deepEqual(writes().map(({path,body})=>({path,body:JSON.parse(body!)})),[
    {path:"/api/telegram-account/onboarding/voice-provider/preview",body:{alias:"personal",provider:"grok_live_subscription.personal"}},
    {path:"/api/telegram-account/onboarding/voice-provider/save",body:{alias:"personal",provider:"grok_live_subscription.personal",confirmation:"paired-fixture"}},
  ]);
  assert.equal(root.findByProps({role:"switch","aria-label":"Voice calls"}).props["aria-checked"],true);
  assert.equal(root.findByProps({role:"switch","aria-label":"Text chat"}).props["aria-checked"],true);
  assert.match(textOf(root),/restart is required/);
});

test("Telegram Behavior keeps the independent account controls mounted when generic fields fail to load and retry", async () => {
  pairedOperator=true;
  auth.setOidcSession(null);
  auth.setToken("paired-fixture");
  failTelegramList=2;
  const root=await mountAt("/config/channels/telegram_account/personal");
  assert.equal(telegramListCount,2);
  assert.ok(root.findAllByType("button").find(node=>textOf(node)==="Retry"));
  assert.equal(root.findByProps({role:"switch","aria-label":"Text chat"}).props["aria-checked"],true);
  const statusReads=()=>sent.filter(request=>request.path==="/api/telegram-account/onboarding/status").length;
  const beforeRetry=statusReads();
  assert.equal(beforeRetry,1);
  const retry=root.findAllByType("button").find(node=>textOf(node)==="Retry")!;
  await click(retry);
  assert.equal(telegramListCount,3);
  assert.equal(root.findByProps({role:"switch","aria-label":"Text chat"}).props["aria-checked"],true);
  assert.equal(statusReads(),beforeRetry,"generic field retry must not remount account onboarding");
  assert.deepEqual(writes(),[]);
});

test("Native tab mounts the independent diagnostic, not account login", async () => {
  const root = await mountAt("/config/channels/telegram_account/personal?tab=native");
  component(root, "TelegramAccountNativeStatus", { channelAlias: "personal" });
  assert.equal(root.findAll((node) => typeof node.type === "function" && node.type.name === "TelegramAccountOnboarding").length, 0);
  const onboarding = sent.filter(request => request.path.includes("/api/telegram-account/onboarding/"));
  assert.equal(onboarding.length, 1);
  assert.ok(onboarding[0]!.path.endsWith("/native/status"));
  assert.deepEqual(JSON.parse(onboarding[0]!.body!), { alias: "personal" });
  assert.equal(textOf(root).includes("Not connected"), false);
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

for (const { locale, cancelLabel } of [
  { locale: "en", cancelLabel: "Cancel" },
  { locale: "de", cancelLabel: "Abbrechen" },
] as const) {
  test(`the OpenAI alias deletion preview uses ${locale} translations and English fallback without deleting anything`, async () => {
    setLocale(locale);
    const root = await mountAt("/config/providers.models/openai");
    const row = component(root, "AliasRow", { alias: "default" });
    const trash = row.findAllByType("button").find((button) => button.props.title === "Delete this alias");
    assert.ok(trash);
    await act(async () => {
      trash.props.onClick({ stopPropagation() {} });
    });
    await settle();
    const preview = component(renderer!.root, "AliasRow", { alias: "default" });
    assert.ok(textOf(preview).includes("No references — safe to delete."));
    assert.ok(preview.findAllByType("button").some((button) => textOf(button) === "Delete"));
    assert.ok(preview.findAllByType("button").some((button) => textOf(button) === cancelLabel));
    assert.deepEqual(writes(), []);
    assert.ok(sent.some((request) => request.path === "/api/config/delete-plan?path=providers.models.openai&key=default"));
  });
}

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
