import assert from "node:assert/strict";
import test from "node:test";
import { Window } from "happy-dom";
import { createJiti } from "jiti";
import * as React from "react";
import { act } from "react";
import type { ListResponseEntry, PatchOp } from "../../lib/api.ts";
import type { OidcSession } from "../../lib/auth.ts";

const base = "providers.speech_to_speech";
const gpt = `${base}.gpt_live_subscription.main`;
const grok = `${base}.grok_live_subscription.main`;
const entry = (path: string, value: string, variants?: string[], optional = false): ListResponseEntry => ({
  path, category: "", populated: value !== "", value, is_secret: false,
  kind: variants ? "enum" : "string", enum_variants: variants,
  type_hint: optional ? "Option<Value>" : "Value",
});

async function withVoiceForm(
  entries: ListResponseEntry[],
  profiles: Record<string, string[] | null>,
  run: (ctx: {
    text: (path: string) => string;
    options: (path: string) => Promise<string[]>;
    choose: (label: string) => Promise<void>;
    save: () => Promise<void>;
    reset: () => Promise<void>;
    remount: () => Promise<void>;
    discard: () => Promise<void>;
    releaseProfile: () => Promise<void>;
    setAdmin: (admin: boolean) => Promise<void>;
    patches: PatchOp[][];
  }) => Promise<void>,
  holdProvider?: string,
  withOidc = false,
  newVoiceProfile?: string,
) {
  const win = new Window();
  const container = win.document.createElement("div");
  win.document.body.appendChild(container);
  const globals: Record<string, unknown> = {
    window: win, document: win.document, navigator: win.navigator,
    HTMLElement: win.HTMLElement, HTMLInputElement: win.HTMLInputElement,
    HTMLSelectElement: win.HTMLSelectElement, HTMLButtonElement: win.HTMLButtonElement,
    Node: win.Node, Element: win.Element, Event: win.Event, MouseEvent: win.MouseEvent,
    KeyboardEvent: win.KeyboardEvent, Text: win.Text,
    getComputedStyle: win.getComputedStyle.bind(win),
    requestAnimationFrame: (cb: FrameRequestCallback) => setTimeout(() => cb(Date.now()), 0),
    cancelAnimationFrame: (id: number) => clearTimeout(id),
    IS_REACT_ACT_ENVIRONMENT: true,
  };
  const previous = new Map(Object.keys(globals).map(key => [key, Object.getOwnPropertyDescriptor(globalThis, key)]));
  for (const [key, value] of Object.entries(globals)) {
    Object.defineProperty(globalThis, key, { value, configurable: true, writable: true });
  }
  const previousFetch = globalThis.fetch;
  const patches: PatchOp[][] = [];
  let releaseProfile: (() => void) | undefined;
  globalThis.fetch = async (input, init) => {
    const url = String(input);
    if (url === "/api/config" && init?.method === "OPTIONS") return Response.json({});
    if (url === "/api/config/list?prefix=providers") return Response.json({ entries });
    if (url.startsWith("/api/config/oauth-profiles?provider=")) {
      const provider = url.split("=")[1]!;
      assert.ok(Object.prototype.hasOwnProperty.call(profiles, provider), `unexpected provider ${provider}`);
      const snapshot = profiles[provider];
      if (provider === holdProvider && !releaseProfile) {
        await new Promise<void>(resolve => { releaseProfile = resolve; });
      }
      return snapshot === null ? new Response(null, { status: 403 }) : Response.json({ profiles: snapshot });
    }
    assert.equal(url, "/api/config");
    assert.equal(init?.method, "PATCH");
    const ops = JSON.parse(String(init.body)) as PatchOp[];
    patches.push(ops);
    for (const op of ops) {
      const field = entries.find(e => e.path === op.path);
      assert.ok(field);
      field.value = op.value;
      field.populated = op.op !== "remove";
    }
    return Response.json({ saved: true, results: ops, warnings: [] });
  };
  let root: ReturnType<typeof import("react-dom/client").createRoot> | undefined;
  let setOidcSession: ((session: OidcSession | null) => void) | undefined;
  const session: OidcSession = {
    kind: "oidc", provider: "oidc.fixture", principal_id: "same-principal",
    display_name: "Operator", admin: true, expires_at: 9999999999, csrf_token: "fixture",
    features: { chat: true, operator_pages: true, config: true },
  };
  const flush = () => new Promise<void>(resolve => setTimeout(resolve, 0));
  try {
    const { createRoot } = await import("react-dom/client");
    const jiti = createJiti(import.meta.url, {
      fsCache: false, jsx: { runtime: "automatic" },
      alias: { "@": new URL("../../", import.meta.url).pathname },
    });
    const { default: FieldForm } = await jiti.import<typeof import("./FieldForm.tsx")>("./FieldForm.tsx");
    const { default: UnsavedChangesBanner } = await jiti.import<typeof import("../layout/UnsavedChangesBanner.tsx")>("../layout/UnsavedChangesBanner.tsx");
    const { ConfigDraftProvider } = await jiti.import<typeof import("../../lib/draftStore.tsx")>("../../lib/draftStore.tsx");
    if (withOidc) {
      ({ setOidcSession } = await jiti.import<typeof import("../../lib/auth.ts")>("../../lib/auth.ts"));
      setOidcSession(session);
    }
    root = createRoot(container as unknown as HTMLElement);
    let pending = newVoiceProfile;
    const claimNewVoiceProfile = (path: string) => {
      if (path !== pending) return false;
      pending = undefined;
      return true;
    };
    let formKey = 0;
    const renderForm = () => root?.render(React.createElement(ConfigDraftProvider, null,
      React.createElement(UnsavedChangesBanner),
      React.createElement(FieldForm, {
        key: formKey, prefix: "providers", title: "Providers", claimNewVoiceProfile,
      })));
    await act(async () => { renderForm(); await flush(); });
    const control = (path: string) => {
      const button = win.document.getElementById(path);
      assert.ok(button instanceof win.HTMLElement, path);
      assert.equal(button.getAttribute("role"), "combobox", path);
      return button;
    };
    await run({
      text: path => control(path).textContent?.trim() ?? "",
      options: async path => {
        await act(async () => { control(path).click(); await flush(); });
        const list = win.document.getElementById(`${path}-listbox`);
        assert.ok(list);
        const labels = [...list.querySelectorAll("[role=option]")].map(el => el.textContent?.trim() ?? "");
        return labels;
      },
      choose: async label => {
        const option = [...container.querySelectorAll("[role=option]")].find(el => el.textContent?.trim() === label);
        assert.ok(option, label);
        await act(async () => { (option as typeof win.HTMLElement.prototype).click(); await flush(); });
      },
      save: async () => {
        const button = [...container.querySelectorAll("button")].find(b => b.textContent?.trim() === "Save");
        assert.ok(button);
        await act(async () => { button.click(); await flush(); });
      },
      reset: async () => {
        const button = container.querySelector('button[title="Reset to default / unset"]');
        assert.ok(button instanceof win.HTMLElement);
        await act(async () => { button.click(); await flush(); });
      },
      remount: async () => {
        formKey += 1;
        await act(async () => { renderForm(); await flush(); });
      },
      discard: async () => {
        const button = [...container.querySelectorAll("button")].find(b => b.textContent?.trim() === "Discard all");
        assert.ok(button);
        await act(async () => { button.click(); await flush(); });
      },
      releaseProfile: async () => {
        assert.ok(releaseProfile);
        await act(async () => { releaseProfile?.(); await flush(); });
      },
      setAdmin: async admin => {
        assert.ok(setOidcSession);
        await act(async () => {
          setOidcSession?.({ ...session, admin });
          await flush();
        });
      },
      patches,
    });
  } finally {
    await act(async () => root?.unmount());
    setOidcSession?.(null);
    globalThis.fetch = previousFetch;
    for (const [key, descriptor] of previous) {
      if (descriptor) Object.defineProperty(globalThis, key, descriptor);
      else Reflect.deleteProperty(globalThis, key);
    }
    await win.happyDOM.close();
  }
}

test("speech model and voice offer only supported values, preserving provider-default voice", async () => {
  const unrelated = `${base}.gemini_live.main.model_kind`;
  await withVoiceForm([
    entry(`${gpt}.model`, "gpt-live-1.1-codex", ["gpt-live-1.1-codex"]),
    entry(`${gpt}.voice`, "", ["sol", "arbor", "breeze"], true),
    entry(unrelated, "native_audio", ["native_audio", "half_cascade"]),
  ], {}, async ({ text, options, choose, save, patches }) => {
    assert.deepEqual(await options(`${gpt}.model`), ["gpt-live-1.1-codex"]);
    await choose("gpt-live-1.1-codex");
    assert.match(text(`${gpt}.voice`), /Provider default/);
    assert.deepEqual(await options(`${gpt}.voice`), ["sol", "arbor", "breeze"]);
    await choose("breeze");
    assert.deepEqual(await options(unrelated), ["—", "native_audio", "half_cascade"]);
    await choose("native_audio");
    await save();
    assert.deepEqual(patches, [[{ op: "replace", path: `${gpt}.voice`, value: "breeze" }]]);
  });
});

test("a newly created subscription stages the sole OAuth ID without saving, and multiple profiles require explicit choice", async () => {
  await withVoiceForm([
    entry(`${gpt}.auth_profile`, "", undefined, true),
    entry(`${grok}.auth_profile`, "", undefined, true),
  ], { "openai-codex": ["openai-codex:default"], xai: ["xai:one", "xai:two"] },
  async ({ text, options, choose, save, patches }) => {
    assert.equal(text(`${gpt}.auth_profile`), "openai-codex:default");
    assert.equal(patches.length, 0);
    assert.deepEqual(await options(`${gpt}.auth_profile`), ["openai-codex:default"]);
    await choose("openai-codex:default");
    assert.match(text(`${grok}.auth_profile`), /Select OAuth profile/);
    assert.deepEqual(await options(`${grok}.auth_profile`), ["xai:one", "xai:two"]);
    await choose("xai:two");
    await save();
    assert.deepEqual(patches[0]?.sort((a, b) => a.path.localeCompare(b.path)), [
      { op: "replace", path: `${gpt}.auth_profile`, value: "openai-codex:default" },
      { op: "replace", path: `${grok}.auth_profile`, value: "xai:two" },
    ]);
  }, undefined, false, `${gpt}.auth_profile`);
});

test("saved OAuth choices are not overwritten, even when absent from the available list", async () => {
  await withVoiceForm([
    entry(`${gpt}.auth_profile`, "openai-codex:older", undefined, true),
    entry(`${grok}.auth_profile`, "xai:one", undefined, true),
  ], { "openai-codex": ["openai-codex:new"], xai: ["xai:one", "xai:two"] },
  async ({ text, options, patches }) => {
    assert.match(text(`${gpt}.auth_profile`), /openai-codex:older/);
    assert.match(text(`${gpt}.auth_profile`), /unavailable/i);
    assert.deepEqual(await options(`${gpt}.auth_profile`), ["openai-codex:new"]);
    assert.equal(text(`${grok}.auth_profile`), "xai:one");
    assert.equal(patches.length, 0);
  });
});

test("a newly created subscription with no matching accounts keeps the server's model default and has no fake choice", async () => {
  await withVoiceForm([
    entry(`${gpt}.model`, "gpt-live-1.1-codex", ["gpt-live-1.1-codex"]),
    entry(`${gpt}.auth_profile`, "", undefined, true),
  ], { "openai-codex": [] }, async ({ text, options, patches }) => {
    assert.equal(text(`${gpt}.model`), "gpt-live-1.1-codex");
    assert.match(text(`${gpt}.auth_profile`), /No matching OAuth profiles/);
    assert.deepEqual(await options(`${gpt}.auth_profile`), []);
    assert.equal(patches.length, 0);
  }, undefined, false, `${gpt}.auth_profile`);
});

test("a late sole-profile result does not recreate a draft after Discard all", async () => {
  await withVoiceForm([
    entry(`${gpt}.voice`, "", ["sol", "breeze"], true),
    entry(`${gpt}.auth_profile`, "", undefined, true),
  ], { "openai-codex": ["openai-codex:default"] },
  async ({ text, options, choose, discard, releaseProfile, save, patches }) => {
    await options(`${gpt}.voice`);
    await choose("breeze");
    await discard();
    await releaseProfile();
    assert.match(text(`${gpt}.auth_profile`), /Select OAuth profile/);
    assert.deepEqual(await options(`${gpt}.auth_profile`), ["openai-codex:default"]);
    await choose("openai-codex:default");
    await save();
    assert.deepEqual(patches, [[{ op: "replace", path: `${gpt}.auth_profile`, value: "openai-codex:default" }]]);
  }, "openai-codex", false, `${gpt}.auth_profile`);
});

test("an operator-only profile response is not applied after the same account loses operator access", async () => {
  const profiles: Record<string, string[] | null> = { "openai-codex": ["openai-codex:old"] };
  await withVoiceForm([
    entry(`${gpt}.auth_profile`, "", undefined, true),
  ], profiles, async ({ text, options, setAdmin, releaseProfile, patches }) => {
    assert.match(text(`${gpt}.auth_profile`), /Loading options/);
    profiles["openai-codex"] = null;
    await setAdmin(false);
    await releaseProfile();
    assert.match(text(`${gpt}.auth_profile`), /Could not load OAuth profiles/);
    assert.deepEqual(await options(`${gpt}.auth_profile`), []);
    assert.equal(patches.length, 0);
  }, "openai-codex", true, `${gpt}.auth_profile`);
});

test("an existing profile with a sole eligible account is never edited merely by browsing", async () => {
  await withVoiceForm([
    entry(`${gpt}.auth_profile`, "", undefined, true),
  ], { "openai-codex": ["openai-codex:default"] }, async ({ text, options, remount, patches }) => {
    assert.match(text(`${gpt}.auth_profile`), /Select OAuth profile/);
    await remount();
    assert.match(text(`${gpt}.auth_profile`), /Select OAuth profile/);
    assert.deepEqual(await options(`${gpt}.auth_profile`), ["openai-codex:default"]);
    assert.equal(patches.length, 0);
  });
});

test("an explicitly saved unset is not automatically re-staged, including a form remount", async () => {
  await withVoiceForm([
    entry(`${gpt}.auth_profile`, "openai-codex:default", undefined, true),
  ], { "openai-codex": ["openai-codex:default"] }, async ({ text, reset, save, remount, patches }) => {
    assert.equal(text(`${gpt}.auth_profile`), "openai-codex:default");
    await reset();
    await save();
    assert.deepEqual(patches, [[{ op: "remove", path: `${gpt}.auth_profile` }]]);
    assert.match(text(`${gpt}.auth_profile`), /Select OAuth profile/);
    await remount();
    assert.match(text(`${gpt}.auth_profile`), /Select OAuth profile/);
    assert.equal(patches.length, 1);
  });
});
