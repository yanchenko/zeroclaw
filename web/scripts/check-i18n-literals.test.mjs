import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { checkLiteralBaseline, scanLiteralStrings } from "./check-i18n-literals.mjs";

function fixture(source, check) {
  const root = mkdtempSync(join(tmpdir(), "zc-web-literals-"));
  try {
    mkdirSync(join(root, "src"), { recursive: true });
    writeFileSync(join(root, "src/Example.tsx"), source);
    writeFileSync(join(root, "src/Example.test.tsx"), "<button>Test-only content</button>");
    check(scanLiteralStrings(root));
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
}

test("new direct JSX text, string branches and presentation props require a catalog lookup", () => {
  fixture(`
    <section>
      <button title="New action" aria-label={'Accessible action'}>Click here</button>
      <span>{saving ? 'Saving' : t('common.save')}</span>
      <span>{enabled && 'Enabled'}</span>
      <span>{error ?? 'Unknown reason'}</span>
      <label>{\`Open \${file}\`}</label>
      <input placeholder={"Search files"} />
    </section>
  `, (found) => {
    assert.deepEqual(found.map(({kind, text}) => [kind, text]), [
      ["prop:title", "New action"],
      ["prop:aria-label", "Accessible action"],
      ["text", "Click here"],
      ["expression", "Saving"],
      ["expression", "Enabled"],
      ["expression", "Unknown reason"],
      ["expression", "Open ${…}"],
      ["prop:placeholder", "Search files"],
    ]);
    assert.equal(checkLiteralBaseline(found, []).length, 8);
  });
});

test("translated lookup and dynamic user/server content are not literals; technical attributes are excluded", () => {
  fixture(`
    <section className="flex gap-2" data-testid="test-marker">
      <button title={t('common.save')} aria-label={server.label}>{t('common.save')}</button>
      <a href="https://example.invalid" title={user.title}>{user.name}</a>
      <input value="protocol-value" placeholder={t('common.search')} />
      <span>{server.status}</span>
      <span>{saving ? t('common.save') : message}</span>
      <span>{count}</span><span>…</span>
    </section>
  `, (found) => assert.deepEqual(found, []));
});

test("baseline is exact and count-sensitive, including documented technical exemptions", () => {
  const legacy = ["src/Example.tsx", "text", "Existing label", 1, "legacy untranslated"];
  const chord = ["src/Example.tsx", "text", "Ctrl+C", 1, "technical: keyboard chord"];
  fixture("<section><p>Existing label</p><kbd>Ctrl+C</kbd></section>", (found) => {
    assert.deepEqual(checkLiteralBaseline(found, [legacy, chord]), []);
  });
  fixture("<section><p>Existing label</p><p>Existing label</p><kbd>Ctrl+C</kbd></section>", (found) => {
    assert.match(checkLiteralBaseline(found, [legacy, chord]).join("\n"), /Existing label.*2.*1/);
  });
  fixture("<section><p>Changed label</p><kbd>Ctrl+C</kbd></section>", (found) => {
    assert.match(checkLiteralBaseline(found, [legacy, chord]).join("\n"), /Changed label/);
  });
  fixture("<section><kbd>Ctrl+C</kbd></section>", (found) => {
    assert.match(checkLiteralBaseline(found, [legacy, chord]).join("\n"), /Existing label.*0.*1/);
  });
  fixture("<section><kbd>Ctrl+C</kbd></section>", (found) => {
    assert.throws(() => checkLiteralBaseline(found, [["src/Example.tsx", "text", "Ctrl+C", 1, ""]]), /reason/);
  });
});
