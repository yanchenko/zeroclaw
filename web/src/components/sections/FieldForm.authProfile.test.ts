import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { createJiti } from "jiti";
import { createElement, createRef } from "react";
import { act, create, type ReactTestRenderer } from "react-test-renderer";
import type { FieldFormHandle } from "./FieldForm.tsx";
import type { PatchOp } from "../../lib/api.ts";

const jiti = createJiti(import.meta.url, {
  fsCache: false,
  jsx: { runtime: "automatic" },
  alias: { "@": new URL("../../", import.meta.url).pathname },
});

async function fixture(t: TestContext, family: string, profiles: string[], current = "", modeAware = false) {
  let tree: ReactTestRenderer;
  const restores: (() => void)[] = [];
  for (const [key, value] of Object.entries({
    window: new EventTarget(), document: new EventTarget(), IS_REACT_ACT_ENVIRONMENT: true,
  })) {
    const previous = Object.getOwnPropertyDescriptor(globalThis, key);
    Object.defineProperty(globalThis, key, { value, configurable: true });
    restores.push(() => {
      if (previous) Object.defineProperty(globalThis, key, previous);
      else Reflect.deleteProperty(globalThis, key);
    });
  }
  t.after(async () => {
    await act(async () => tree?.unmount());
    restores.reverse().forEach((restore) => restore());
  });

  const prefix = `providers.speech_to_speech.${family}.call`;
  const path = `${prefix}.auth_profile`;
  const patches: PatchOp[][] = [];
  let mode = "subscription";
  let keySet = false;
  const isGpt = family === "gpt_live";
  let voice = isGpt ? "sol" : "eve";
  let model = "gpt-live-1.1-codex";
  const voiceSubscription = isGpt ? ["sol"] : ["eve"];
  const voiceApi = isGpt ? ["marin", "cedar"] : ["ara", "eve"];
  t.mock.method(globalThis, "fetch", async (input: unknown, init?: RequestInit) => {
    const url = String(input);
    if (init?.method === "OPTIONS" || url === "/api/config/schema") return Response.json({});
    if (url === "/api/config/sections") return Response.json({ sections: [] });
    if (url === `/api/config/list?prefix=${prefix}`) return Response.json({
      entries: [{ path, kind: "enum", type_hint: "Option<String>", value: current || "<unset>",
        populated: Boolean(current), is_secret: false, enum_variants: profiles },
        ...(modeAware ? [
          {path: `${prefix}.auth_mode`, kind: "enum", type_hint: "VoiceAuthMode", value: mode,
            populated: true, is_secret: false, enum_variants: ["subscription","api_key"]},
          {path: `${prefix}.api_key`, kind: "string", type_hint: "Option<String>",
            populated: keySet, is_secret: true},
          {path: `${prefix}.voice`, kind: "enum", type_hint: "Option<String>", value: voice,
            populated: true, is_secret: false, enum_variants: mode === "api_key" ? voiceApi : voiceSubscription,
            enum_variants_by_auth_mode: {subscription:voiceSubscription,api_key:voiceApi}},
          ...(isGpt ? [{path: `${prefix}.model`,kind:"enum",type_hint:"Option<String>",value:model,populated:true,is_secret:false,
            enum_variants:mode==="api_key"?["gpt-live-1.2","gpt-live-1.1"]:["gpt-live-1.1-codex"],
            enum_variants_by_auth_mode:{subscription:["gpt-live-1.1-codex"],api_key:["gpt-live-1.2","gpt-live-1.1"]}}] : []),
        ] : [])],
    });
    assert.equal(url, "/api/config");
    assert.equal(init?.method, "PATCH");
    const ops = JSON.parse(String(init?.body)) as PatchOp[];
    patches.push(ops);
    for (const op of ops) {
      if (op.path === path) current = String(op.value ?? "");
      if (op.path === `${prefix}.auth_mode`) mode = String(op.value);
      if (op.path === `${prefix}.api_key`) keySet = op.op !== "remove";
      if (op.path === `${prefix}.voice`) voice = String(op.value);
      if (op.path === `${prefix}.model`) model = String(op.value);
    }
    return Response.json({ saved: true, results: ops, warnings: [] });
  });
  const { default: FieldForm } = await jiti.import<typeof import("./FieldForm.tsx")>("./FieldForm.tsx");
  const { ConfigDraftProvider } = await jiti.import<typeof import("../../lib/draftStore.tsx")>("../../lib/draftStore.tsx");
  const ref = createRef<FieldFormHandle>();
  await act(async () => {
    tree = create(createElement(ConfigDraftProvider, null, createElement(FieldForm, { prefix, ref })));
  });
  await act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
  const selector = () => tree.root.findAllByType("button").find((n) => n.props.role === "combobox")!;
  const open = async () => act(async () => selector().props.onClick());
  const options = () => tree.root.findAll((n) => n.props.role === "option" && typeof n.type === "string");
  const choose = async (index: number) => act(async () => options()[index]!.props.onClick());
  const save = async () => act(async () => { assert.ok(await ref.current!.flushSave()); });
  const control = (leaf: string) => tree.root.findAll((n) => typeof n.type === "string" && n.props.id === `${prefix}.${leaf}`)[0];
  const select = async (leaf: string, label: string) => {
    await act(async () => control(leaf)!.props.onClick());
    const option = options().find((n) => n.findAllByType("span").some(span => span.children.includes(label)));
    assert.ok(option);
    await act(async () => option.props.onClick());
  };
  return { selector, open, options, choose, save, patches, path, prefix, control, select };
}

test("voice authorization selection saves the selected stored profile exactly", async (t) => {
  const f = await fixture(t, "gpt_live", ["openai-codex:personal", "openai-codex:second"]);
  assert.ok(f.selector());
  assert.equal(f.patches.length, 0);
  await f.open();
  assert.equal(f.options().length, 3);
  await f.choose(2);
  await f.save();
  assert.equal(f.patches[0]?.[0]?.path, f.path);
  assert.equal(f.patches[0]?.[0]?.value, "openai-codex:second");
});

test("when no authorization profile is connected the selector can clear an old selection", async (t) => {
  const f = await fixture(t, "grok_live", [], "xai:retired");
  assert.ok(f.selector());
  await f.open();
  assert.equal(f.options().length, 1);
  await f.choose(0);
  await f.save();
  assert.equal(f.patches[0]?.[0]?.path, f.path);
  assert.equal(f.patches[0]?.[0]?.value, "");
});

test("switching billing mode uses a single draft save and the matching credential and voice options", async (t) => {
  const f = await fixture(t, "grok_live", ["xai:fixture"], "xai:fixture", true);
  assert.ok(f.control("auth_profile"));
  assert.equal(Boolean(f.control("api_key")), false);
  await f.select("auth_mode", "API key");
  assert.equal(Boolean(f.control("auth_profile")), false);
  assert.ok(f.control("api_key"));
  await act(async () => f.control("api_key")!.props.onChange({target:{value:"fixture-api-key"}}));
  await f.select("voice", "ara");
  await f.save();
  assert.deepEqual(f.patches[0]?.map(op => [op.path,op.op,op.value ?? null]).sort(), [
    [`${f.prefix}.api_key`,"replace","fixture-api-key"],
    [`${f.prefix}.auth_mode`,"replace","api_key"],
    [`${f.prefix}.auth_profile`,"remove",null],
    [`${f.prefix}.voice`,"replace","ara"],
  ].sort());
  await f.select("auth_mode", "Subscription");
  assert.equal(Boolean(f.control("api_key")), false);
  await f.select("auth_profile", "xai:fixture");
  await f.save();
  assert.deepEqual(f.patches[1]?.map(op => [op.path,op.op,op.value ?? null]).sort(), [
    [`${f.prefix}.api_key`,"remove",null],
    [`${f.prefix}.auth_mode`,"replace","subscription"],
    [`${f.prefix}.auth_profile`,"replace","xai:fixture"],
    [`${f.prefix}.voice`,"replace","eve"],
  ].sort());
});


test("GPT paid mode replaces incompatible subscription model and voice and removes OAuth selection in one save", async (t) => {
  const f = await fixture(t,"gpt_live",["openai-codex:fixture"],"openai-codex:fixture",true);
  await f.select("auth_mode","API key");
  assert.equal(f.control("auth_profile"),undefined);
  assert.ok(f.control("api_key"));
  await act(async()=>f.control("api_key")!.props.onChange({target:{value:"fixture-gpt-key"}}));
  await f.save();
  assert.deepEqual(f.patches[0]?.map(op=>[op.path,op.op,op.value??null]).sort(),[
    [`${f.prefix}.api_key`,"replace","fixture-gpt-key"],
    [`${f.prefix}.auth_mode`,"replace","api_key"],
    [`${f.prefix}.auth_profile`,"remove",null],
    [`${f.prefix}.model`,"replace","gpt-live-1.2"],
    [`${f.prefix}.voice`,"replace","marin"],
  ].sort());
});
