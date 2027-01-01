import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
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
