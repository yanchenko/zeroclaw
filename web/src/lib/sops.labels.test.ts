import assert from "node:assert/strict";
import test from "node:test";
import { Window } from "happy-dom";

const window = new Window({ url: "http://localhost:42617/" });
Object.assign(globalThis, {
  window, document: window.document, location: window.location,
  localStorage: window.localStorage, sessionStorage: window.sessionStorage,
});
const { runStatusLabel } = await import("./sops.ts");
const { setLocale } = await import("./i18n.ts");

test("queued SOP runs render a translated status, not the raw localization key", () => {
  setLocale("en");
  assert.equal(runStatusLabel("queued"), "queued");
});
