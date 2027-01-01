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

async function fixture(t: TestContext, family: string, profiles: string[], current = "") {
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
  t.mock.method(globalThis, "fetch", async (input: unknown, init?: RequestInit) => {
    const url = String(input);
    if (init?.method === "OPTIONS" || url === "/api/config/schema") return Response.json({});
    if (url === "/api/config/sections") return Response.json({ sections: [] });
    if (url === `/api/config/list?prefix=${prefix}`) return Response.json({
      entries: [{ path, kind: "enum", type_hint: "Option<String>", value: current || "<unset>",
        populated: Boolean(current), is_secret: false, enum_variants: profiles }],
    });
    assert.equal(url, "/api/config");
    assert.equal(init?.method, "PATCH");
    const ops = JSON.parse(String(init?.body)) as PatchOp[];
    patches.push(ops);
    current = String(ops[0]?.value ?? "");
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
  return { selector, open, options, choose, save, patches, path };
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
