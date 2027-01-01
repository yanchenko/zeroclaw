import { readFileSync, readdirSync } from "node:fs";
import { join, relative, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import postcss from "postcss";
import selectorParser from "postcss-selector-parser";
import valueParser from "postcss-value-parser";
import ts from "typescript";
import { build } from "vite";

const webRoot = resolve(import.meta.dirname, "..");
// Check named design-token utilities, not every class in the application.
const tokenUtility = /(?:^|:)!?[a-z][\w-]*-(?:pc|status)-[\w-]+(?:\/\S+)?!?$/;
const customProperty = /^--[\w-]+$/;
const generatedApi = /^lib\/api-(?:generated|descriptions|enums)\.ts$/;

function unknownVars(value, declarations) {
  const missing = new Set();
  valueParser(value).walk((node) => {
    if (node.type !== "function" || node.value.toLowerCase() !== "var" || node.unclosed) return;
    const args = node.nodes.filter((part) => part.type !== "space" && part.type !== "comment");
    const name = args[0]?.value;
    // A comma introduces a fallback, including the valid empty fallback.
    // Walking into the fallback separately also checks nested var() calls.
    if (customProperty.test(name) && !declarations.has(name) &&
        !args.some((part) => part.type === "div" && part.value === ",")) {
      missing.add(name);
    }
  });
  return missing;
}

function selectors(rule) {
  const names = new Set();
  selectorParser((root) => root.walkClasses((node) => { names.add(node.value); }))
    .processSync(rule.selector);
  return names;
}

function literalText(node) {
  if (ts.isStringLiteralLike(node)) return node.text;
  if (ts.isTemplateHead(node) || ts.isTemplateMiddle(node) || ts.isTemplateTail(node)) {
    // Never mistake a fragment adjoining an interpolation for a whole class.
    let text = node.text;
    if (!ts.isTemplateHead(node)) text = text.replace(/^\S+/, "");
    if (!ts.isTemplateTail(node)) text = text.replace(/\S+$/, "");
    return text;
  }
  return null;
}

function jsxAttribute(node) {
  for (let parent = node.parent; parent; parent = parent.parent) {
    if (ts.isJsxAttribute(parent)) return parent.name.getText();
    if (ts.isJsxElement(parent) || ts.isJsxSelfClosingElement(parent)) break;
  }
  return undefined;
}

function classTokens(text, attribute, classes) {
  if (attribute && attribute !== "className" && attribute !== "class") return [];
  const tokens = text.trim().split(/\s+/).filter(Boolean);
  // Also handle complete class lists declared as constants or returned by
  // helpers. Ordinary prose containing a token-like example is not a list.
  if (!attribute && !tokens.every((token) =>
    classes.has(token) || tokenUtility.test(token) || /[-:[(]/.test(token))) {
    return [];
  }
  return tokens;
}

function isStyleValue(text, attribute) {
  if (attribute === "style") return true;
  if (attribute) return false;
  // Inline style constants commonly start with a CSS function, numeric value,
  // or color. Class lists are checked separately against compiled declarations.
  return /^(?:[a-z-]+\(|[+-]?(?:\d|\.\d)|#)/i.test(text.trim());
}

function sourceFiles(root) {
  const src = join(root, "src");
  return readdirSync(src, { recursive: true })
    .filter((file) => /\.(?:css|[cm]?[jt]sx?)$/.test(file) &&
      !/\.(?:test|spec)\.|\.d\.ts$/.test(file) && !generatedApi.test(file))
    .sort()
    .map((file) => join(src, file));
}

async function compiledStyles(root) {
  // Use the actual Vite config and Tailwind source discovery, without
  // building JS, generating the Rust API contract, or writing dist files.
  const result = await build({
    root,
    logLevel: "error",
    build: { write: false, rolldownOptions: { input: join(root, "src/index.css") } },
  });
  const outputs = (Array.isArray(result) ? result : [result]).flatMap((item) => item.output);
  const assets = outputs.filter((item) => item.type === "asset" && item.fileName.endsWith(".css"));
  if (assets.length === 0) throw new Error("Style token check: Vite emitted no CSS");
  return assets.map((item) => postcss.parse(item.source.toString()));
}

export async function checkStyleTokens(root = webRoot) {
  const compiled = await compiledStyles(root);
  const declarations = new Set();
  const classes = new Map();
  const sourceCss = [];
  const literals = [];
  const findings = [];
  const report = (location, message) => findings.push(`${location}: ${message}`);

  for (const css of compiled) {
    css.walkDecls((decl) => { if (customProperty.test(decl.prop)) declarations.add(decl.prop); });
    css.walkAtRules("property", (rule) => declarations.add(rule.params));
    css.walkRules((rule) => {
      for (const name of selectors(rule)) classes.set(name, new Set());
    });
  }

  // ThemeContext applies these vars dynamically. A token present in every
  // palette is a definition; a one-off typo in one theme is not.
  const palettes = JSON.parse(readFileSync(join(root, "src/contexts/themes.json"), "utf8"));
  for (const name of Object.keys(palettes[0].vars)) {
    if (palettes.every((palette) => Object.hasOwn(palette.vars, name))) declarations.add(name);
  }

  for (const file of sourceFiles(root)) {
    const path = relative(root, file);
    const source = readFileSync(file, "utf8");
    if (file.endsWith(".css")) {
      sourceCss.push({ css: postcss.parse(source, { from: file }), path });
      continue;
    }
    const ast = ts.createSourceFile(file, source, ts.ScriptTarget.Latest, true);
    function visit(node) {
      // Runtime custom-property definitions in style objects and setProperty().
      if (ts.isPropertyAssignment(node) && ts.isStringLiteralLike(node.name) &&
          customProperty.test(node.name.text)) declarations.add(node.name.text);
      if (ts.isCallExpression(node) && ts.isPropertyAccessExpression(node.expression) &&
          node.expression.name.text === "setProperty" && node.arguments.length >= 2 &&
          ts.isStringLiteralLike(node.arguments[0]) &&
          customProperty.test(node.arguments[0].text)) declarations.add(node.arguments[0].text);

      const text = literalText(node);
      if (text !== null && text.length > 0 &&
          !(ts.isPropertyAssignment(node.parent) && node.parent.name === node)) {
        const line = ast.getLineAndCharacterOfPosition(node.getStart(ast)).line + 1;
        literals.push({ text, attribute: jsxAttribute(node), location: `${path}:${line}` });
      }
      ts.forEachChild(node, visit);
    }
    visit(ast);
  }

  // Arbitrary values and custom-property shorthand are expanded by Tailwind.
  // Locate unknown references within their actual generated declarations,
  // not by interpreting Tailwind's bracket/variant syntax ourselves.
  for (const css of compiled) {
    css.walkDecls((decl) => {
      const missing = unknownVars(decl.value, declarations);
      if (missing.size === 0) return;
      for (let parent = decl.parent; parent; parent = parent.parent) {
        if (parent.type !== "rule") continue;
        for (const name of selectors(parent)) {
          if (name.includes("[") || name.includes("(")) {
            for (const token of missing) classes.get(name).add(token);
          }
        }
      }
    });
  }

  for (const { css, path } of sourceCss) {
    css.walkDecls((decl) => {
      for (const token of unknownVars(decl.value, declarations)) {
        report(`${path}:${decl.source.start.line}`,
          `Unknown CSS custom property ${token}`);
      }
    });
  }
  for (const { text, attribute, location } of literals) {
    for (const token of classTokens(text, attribute, classes)) {
      if (tokenUtility.test(token) && !classes.has(token)) {
        report(location, `Unknown design-token utility ${token}`);
      }
      for (const name of classes.get(token) ?? []) {
        report(location, `Unknown CSS custom property ${name} in ${token}`);
      }
    }
    if (isStyleValue(text, attribute)) {
      for (const token of unknownVars(text, declarations)) {
        report(location, `Unknown CSS custom property ${token}`);
      }
    }
  }

  return findings.sort();
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const findings = await checkStyleTokens(process.argv[2] ? resolve(process.argv[2]) : webRoot);
  if (findings.length) {
    console.error(findings.join("\n"));
    process.exitCode = 1;
  } else {
    console.log("Style token check passed");
  }
}
