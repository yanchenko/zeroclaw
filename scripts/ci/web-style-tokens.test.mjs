import assert from "node:assert/strict";
import { copyFileSync, mkdirSync, mkdtempSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { test } from "node:test";
import { checkStyleTokens } from "../../web/scripts/check-style-tokens.mjs";

test("style gate rejects missing tokens using the real Tailwind compiler", async () => {
  const web = resolve(import.meta.dirname, "../../web");
  const root = mkdtempSync(join(tmpdir(), "zeroclaw-style-check-"));
  try {
    symlinkSync(join(web, "node_modules"), join(root, "node_modules"), "junction");
    copyFileSync(join(web, "vite.config.ts"), join(root, "vite.config.ts"));
    mkdirSync(join(root, "scripts"));
    copyFileSync(join(web, "scripts/generate-i18n.mjs"), join(root, "scripts/generate-i18n.mjs"));
    writeFileSync(join(root, "package.json"), '{"type":"module"}');
    mkdirSync(join(root, "src/contexts"), { recursive: true });
    writeFileSync(join(root, "src/contexts/themes.json"), JSON.stringify([
      { vars: { "--runtime-theme": "red", "--one-theme-only": "red" } },
      { vars: { "--runtime-theme": "blue" } },
    ]));
    const css = [
      '@import "tailwindcss";',
      '@theme { --color-pc-base: var(--runtime-theme); }',
      '@property --registered { syntax: "<color>"; inherits: true; initial-value: black; }',
      '.card { @apply bg-pc-base; color: var(--missing-css); }',
    ].join("\n");
    const component = [
      'const css = "inline-flex hover:bg-pc-base/25 md:bg-pc-typo/50";',
      'const valid = "md:hover:bg-pc-base/50 bg-pc-base! [&>span]:bg-pc-base";',
      'const doc = "Use bg-pc-typo-in-prose as an example";',
      'const prose = "Example var(--missing-in-prose)";',
      'const runtimeClass = `bg-pc-${state}`;',
      'const template = `${css} bg-pc-template-typo`;',
      'document.documentElement.style.setProperty("--runtime-style", "red");',
      'const raw = "var(--missing-inline)";',
      'const fallback = "var(--optional, var(--registered))";',
      'const nested = "var(--optional, var(--missing-nested))";',
      'const partialTheme = "var(--one-theme-only)";',
      'const propertyName = "--pc-bg-does-not-exist";',
      'export function Example() {',
      '  return <div className={`${valid} bg-[var(--missing-arbitrary)] bg-(--missing-shorthand)`}',
      '    aria-label="bg-pc-not-a-class" style={{ "--local": "red", borderColor: "var(--local)",',
      '      color: "var(--runtime-style)", background: "var(--optional,)" }} />;',
      '}',
    ].join("\n");
    writeFileSync(join(root, "src/index.css"), css);
    writeFileSync(join(root, "src/Example.tsx"), component);
    writeFileSync(join(root, "src/Example.test.tsx"), 'const fixture = "bg-pc-test-only";');

    assert.deepEqual(await checkStyleTokens(root), [
      "src/Example.tsx:1: Unknown design-token utility md:bg-pc-typo/50",
      "src/Example.tsx:10: Unknown CSS custom property --missing-nested",
      "src/Example.tsx:11: Unknown CSS custom property --one-theme-only",
      "src/Example.tsx:14: Unknown CSS custom property --missing-arbitrary in bg-[var(--missing-arbitrary)]",
      "src/Example.tsx:14: Unknown CSS custom property --missing-shorthand in bg-(--missing-shorthand)",
      "src/Example.tsx:6: Unknown design-token utility bg-pc-template-typo",
      "src/Example.tsx:8: Unknown CSS custom property --missing-inline",
      "src/index.css:4: Unknown CSS custom property --missing-css",
    ].sort());

    writeFileSync(join(root, "src/index.css"), css.replace("--missing-css", "--registered"));
    writeFileSync(join(root, "src/Example.tsx"), component
      .replace("md:bg-pc-typo/50", "md:bg-pc-base/50")
      .replace("bg-pc-template-typo", "bg-pc-base")
      .replace("--missing-inline", "--registered")
      .replace("--missing-nested", "--registered")
      .replace("--one-theme-only", "--runtime-theme")
      .replace("--missing-arbitrary", "--runtime-theme")
      .replace("--missing-shorthand", "--runtime-theme"));
    assert.deepEqual(await checkStyleTokens(root), []);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});
