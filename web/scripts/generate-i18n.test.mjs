import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { createServer } from "vite";
import { compileCatalog, generateTranslations } from "./generate-i18n.mjs";

test("Fluent values preserve legacy interpolation, punctuation and edge spaces", () => {
  const messages = compileCatalog([
    "web-common-cancel = Cancel",
    'web-agent-open_config_prefix = Open{ " " }',
    'web-agent-open_config_suffix = { " " }config',
    'web-agent-cmd_unknown = Unknown command { "{cmd}" }.',
    'web-sops-arg_binding_placeholder = value or { "{{steps.N.path}}" }',
    'web-sops-rename_failed = Saved { "\\"{name}\\"" }…',
    "web-first-line = Überprüfen",
  ].join("\n"), "en", "fixture");
  assert.deepEqual(messages, {
    "common.cancel": "Cancel",
    "agent.open_config_prefix": "Open ",
    "agent.open_config_suffix": " config",
    "agent.cmd_unknown": "Unknown command {cmd}.",
    "sops.arg_binding_placeholder": "value or {{steps.N.path}}",
    "sops.rename_failed": 'Saved "{name}"…',
    "first.line": "Überprüfen",
  });
});

test("catalog validation rejects malformed, duplicate, empty and unsupported messages", () => {
  const invalid = [
    "web-common-cancel = Cancel\nweb-common-cancel = Duplicate",
    "web-common-cancel =",
    'web-common-cancel = { " " }',
    "wrong-prefix = Unexpected",
    "web-common--cancel = Ambiguous",
    "web-common-cancel = { $unbound }",
    "web-common-cancel =\n    .label = No value",
  ];
  for (const source of invalid) {
    assert.throws(() => compileCatalog(source, "en", "fixture"), /fixture/, source);
  }
});

test("generation is deterministic and validates every locale before replacing the output", () => {
  const root = mkdtempSync(join(tmpdir(), "zc-web-locales-"));
  const output = join(root, "generated.ts");
  try {
    for (const [locale, value] of [
      ["en", "web-common-cancel = Cancel\nweb-common-save = Save"],
      ["de", "web-common-cancel = Abbrechen\nweb-extra-key = Zusatz"],
    ]) {
      mkdirSync(join(root, locale));
      writeFileSync(join(root, locale, "web.ftl"), value);
    }
    const compiled = generateTranslations(root, output);
    assert.deepEqual(compiled, {
      de: { "common.cancel": "Abbrechen", "extra.key": "Zusatz" },
      en: { "common.cancel": "Cancel", "common.save": "Save" },
    });
    const first = readFileSync(output, "utf8");
    generateTranslations(root, output);
    assert.equal(readFileSync(output, "utf8"), first);
    writeFileSync(join(root, "de", "web.ftl"), "web-common-cancel =");
    assert.throws(() => generateTranslations(root, output), /de/);
    assert.equal(readFileSync(output, "utf8"), first);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("running Vite dev server refreshes served translations on catalog edits", async () => {
  const root = mkdtempSync(join(tmpdir(), "zc-web-i18n-dev-"));
  const locales = join(root, "locales");
  const output = join(root, "src/lib/i18n.generated.ts");
  let server;
  try {
    mkdirSync(join(locales, "en"), { recursive: true });
    mkdirSync(join(root, "src/lib"), { recursive: true });
    symlinkSync(fileURLToPath(new URL("../node_modules", import.meta.url)), join(root, "node_modules"), "junction");
    const english = join(locales, "en/web.ftl");
    writeFileSync(english, "web-common-cancel = Cancel");
    generateTranslations(locales, output);
    server = await createServer({
      root,
      configFile: fileURLToPath(new URL("../vite.config.ts", import.meta.url)),
      server: { host: "127.0.0.1", port: 0, strictPort: true },
      optimizeDeps: { noDiscovery: true, include: [] },
    });
    await server.listen();
    const port = server.httpServer.address().port;
    const served = async () => {
      const response = await fetch(`http://127.0.0.1:${port}/src/lib/i18n.generated.ts`, {
        signal: AbortSignal.timeout(2000),
      });
      assert.equal(response.status, 200);
      return await response.text();
    };
    async function waitFor(probe, description) {
      const deadline = Date.now() + 5000;
      do {
        if (probe(await served())) return;
        await new Promise((resolve) => setTimeout(resolve, 50));
      } while (Date.now() < deadline);
      assert.fail(description);
    }
    assert.match(await served(), /Cancel/);
    writeFileSync(english, "web-common-cancel = Stop editing");
    await waitFor((source) => source.includes("Stop editing"), "edited FTL was not served");

    mkdirSync(join(locales, "de"));
    writeFileSync(join(locales, "de/web.ftl"), "web-common-cancel = Abbrechen");
    await waitFor((source) => source.includes("Abbrechen"), "added FTL was not served");

    rmSync(join(locales, "de"), { recursive: true });
    await waitFor((source) => !source.includes("Abbrechen"), "deleted catalog remained served");
  } finally {
    await server?.close();
    rmSync(root, { recursive: true, force: true });
  }
});

test("generation rejects lost or altered display tokens in translated values", () => {
  const root = mkdtempSync(join(tmpdir(), "zc-web-placeholders-"));
  const output = join(root, "generated.ts");
  try {
    mkdirSync(join(root, "en"));
    mkdirSync(join(root, "de"));
    writeFileSync(join(root, "en/web.ftl"), [
      'web-agent-cmd_unknown = Unknown command { "{cmd}" }.',
      'web-test-count = { "{name} {count} {name}" }',
      'web-sops-call_binding_hint = Use { "{{steps.N.path}}" }',
      'web-test-braces = { "{an English example}" }',
    ].join("\n"));
    const german = join(root, "de/web.ftl");
    const valid = [
      'web-agent-cmd_unknown = Unbekannter Befehl { "{cmd}" }.',
      'web-test-count = { "{count} {name} {name}" }',
      'web-sops-call_binding_hint = Nutze { "{{steps.N.path}}" }',
      'web-test-braces = { "{ein deutsches Beispiel}" }',
    ].join("\n");
    writeFileSync(german, valid);
    generateTranslations(root, output);
    const first = readFileSync(output, "utf8");
    for (const [from, to, key] of [
      ['{ "{cmd}" }', "?", "agent.cmd_unknown"],
      ["{count} {name} {name}", "{count} {name}", "test.count"],
      ["{{steps.N.path}}", "{steps.N.path}", "sops.call_binding_hint"],
    ]) {
      writeFileSync(german, valid.replace(from, to));
      assert.throws(() => generateTranslations(root, output), (error) =>
        error.message.includes("de") && error.message.includes(key));
      assert.equal(readFileSync(output, "utf8"), first);
    }
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});
