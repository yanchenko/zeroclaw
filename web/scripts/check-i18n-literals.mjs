// A narrow AST guard for direct React presentation literals. Dynamic
// values and arbitrary data flow (including server metadata) are not inferred.
import { readFileSync, readdirSync } from "node:fs";
import { join, relative, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";
import ts from "typescript";

const presentationProps = new Set([
  "alt", "aria-label", "aria-description", "aria-valuetext", "aria-roledescription",
  "ariaLabel", "caption", "children", "confirmLabel", "cancelLabel", "description",
  "emptyMessage", "emptyText", "helperText", "hint", "label", "message", "note", "placeholder",
  "subtitle", "title", "tooltip",
]);

function* jsxFiles(root) {
  for (const entry of readdirSync(root, { withFileTypes: true }).sort((a, b) => a.name.localeCompare(b.name))) {
    const path = join(root, entry.name);
    if (entry.isDirectory() && entry.name !== "__tests__") yield* jsxFiles(path);
    else if (entry.isFile() && /\.[jt]sx$/.test(entry.name) && !/\.(test|spec)\.[jt]sx$/.test(entry.name)) yield path;
  }
}

export function scanLiteralStrings(root) {
  const found = [];
  for (const path of jsxFiles(join(root, "src"))) {
    const file = relative(root, path).split(sep).join("/");
    const source = ts.createSourceFile(path, readFileSync(path, "utf8"), ts.ScriptTarget.Latest, true);
    function add(kind, text, node) {
      // Collapse source formatting only; punctuation, numbers and glyphs alone
      // do not require a linguistic translation.
      text = text.replace(/\s+/g, " ").trim();
      if (!/\p{L}/u.test(text)) return;
      found.push({ file, kind, text, line: source.getLineAndCharacterOfPosition(node.getStart(source)).line + 1 });
    }
    function expression(node, kind) {
      if (!node) return;
      if (ts.isStringLiteralLike(node)) add(kind, node.text, node);
      else if (ts.isTemplateExpression(node)) {
        add(kind, node.head.text + node.templateSpans.map((span) => "${…}" + span.literal.text).join(""), node);
      } else if (ts.isParenthesizedExpression(node) || ts.isAsExpression(node) || ts.isSatisfiesExpression(node) || ts.isNonNullExpression(node)) {
        expression(node.expression, kind);
      } else if (ts.isConditionalExpression(node)) {
        expression(node.whenTrue, kind);
        expression(node.whenFalse, kind);
      } else if (ts.isBinaryExpression(node)) {
        switch (node.operatorToken.kind) {
          case ts.SyntaxKind.BarBarToken:
          case ts.SyntaxKind.QuestionQuestionToken:
          case ts.SyntaxKind.PlusToken:
            expression(node.left, kind);
            // Fall through: the right side may also be displayed.
          case ts.SyntaxKind.AmpersandAmpersandToken:
            expression(node.right, kind);
        }
      }
    }
    function visit(node) {
      if (ts.isJsxText(node)) add("text", node.text, node);
      else if (ts.isJsxAttribute(node) && presentationProps.has(node.name.getText(source))) {
        const kind = "prop:" + node.name.getText(source);
        if (node.initializer && ts.isStringLiteral(node.initializer)) add(kind, node.initializer.text, node.initializer);
        else if (node.initializer && ts.isJsxExpression(node.initializer)) expression(node.initializer.expression, kind);
      } else if (ts.isJsxExpression(node) && (ts.isJsxElement(node.parent) || ts.isJsxFragment(node.parent))) {
        expression(node.expression, "expression");
      }
      ts.forEachChild(node, visit);
    }
    visit(source);
  }
  return found;
}

export function checkLiteralBaseline(found, baseline) {
  const identity = (file, kind, text) => JSON.stringify([file, kind, text]);
  const expected = new Map();
  for (const [file, kind, text, count, reason] of baseline) {
    if (![file, kind, text, reason].every((v) => typeof v === "string" && v.trim()) ||
        !Number.isSafeInteger(count) || count < 1) throw new Error("Invalid literal baseline entry (path, kind, text, count and reason required)");
    const key = identity(file, kind, text);
    if (expected.has(key)) throw new Error("Duplicate literal baseline entry " + key);
    expected.set(key, count);
  }
  const actual = new Map();
  for (const {file, kind, text, line} of found) {
    const key = identity(file, kind, text);
    const entry = actual.get(key) ?? {count: 0, line};
    entry.count++;
    actual.set(key, entry);
  }
  const failures = [];
  for (const key of new Set([...actual.keys(), ...expected.keys()])) {
    const [file, kind, text] = JSON.parse(key);
    const observed = actual.get(key);
    const count = observed?.count ?? 0;
    const allowed = expected.get(key) ?? 0;
    if (count !== allowed) {
      failures.push(`${file}${observed ? ":" + observed.line : ""} ${kind} ${JSON.stringify(text)}: found ${count}, baseline ${allowed}`);
    }
  }
  return failures;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const root = fileURLToPath(new URL("../", import.meta.url));
  const baseline = JSON.parse(readFileSync(join(root, "scripts/i18n-literals-baseline.json"), "utf8"));
  const failures = checkLiteralBaseline(scanLiteralStrings(root), baseline);
  if (failures.length) {
    console.error(failures.join("\n") + "\nUse a Fluent lookup for new presentation text; reduce baseline counts when legacy text is removed.");
    process.exitCode = 1;
  } else console.log("Direct JSX localization guard passed.");
}
