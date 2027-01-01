import assert from "node:assert/strict";
import test from "node:test";
import type { t, tLocale, useLocale } from "./i18n";
import { translations } from "./i18n.generated.ts";

// These checks run in the existing dashboard typecheck. Missing mandatory
// English keys must be rejected by every non-optional translation entry point.
type AssertFalse<T extends false> = T;
type Missing = "test.not_a_translation";
export type TranslationKeyContract = [
  AssertFalse<Missing extends Parameters<typeof t>[0] ? true : false>,
  AssertFalse<Missing extends Parameters<typeof tLocale>[0] ? true : false>,
  AssertFalse<Missing extends Parameters<ReturnType<typeof useLocale>["t"]>[0] ? true : false>,
];

test("all defined dashboard translations have a nonempty string value", () => {
  for (const [locale, entries] of Object.entries(translations)) {
    assert.ok(Object.keys(entries).length > 0, locale);
    for (const [key, value] of Object.entries(entries)) {
      assert.ok(value.trim(), `${locale}:${key}`);
    }
  }
});
