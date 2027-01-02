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

function respond(path: string, method: string, rawBody: string | null): Response {
  const json = (status: number, body: unknown) =>
    new Response(JSON.stringify(body), { status, headers: { "Content-Type": "application/json" } });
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
        createElement(
          ConfigDraftProvider,
          null,
          createElement(
            Routes,
            null,
            createElement(Route, { path: "/config/:section", element: createElement(Config) }),
            createElement(Route, { path: "/config/:section/:type", element: createElement(Config) }),
            createElement(Route, { path: "/config/:section/:type/:alias", element: createElement(Config) }),
          ),
        ),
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
  stored.clear();
  here = "";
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
