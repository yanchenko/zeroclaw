import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { act, createElement, useState } from "react";
import { Window, type HTMLElement as HappyElement } from "happy-dom";
import { createJiti } from "jiti";

const dom = new Window({ url: "http://localhost/" });
for (const key of [
  "window", "document", "navigator", "HTMLElement", "HTMLInputElement",
  "HTMLButtonElement", "Node", "Element", "Event", "MouseEvent",
  "KeyboardEvent", "FocusEvent", "Text",
] as const) {
  Object.defineProperty(globalThis, key, {
    configurable: true, writable: true,
    value: key === "window" ? dom : dom[key as keyof Window],
  });
}
Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
const { createRoot } = await import("react-dom/client");
const jiti = createJiti(import.meta.url, {
  fsCache: false,
  jsx: { runtime: "automatic" },
  alias: { "@": new URL("../../", import.meta.url).pathname },
});
const { ComboBox } = await jiti.import<typeof import("./ComboBox.tsx")>("./ComboBox.tsx");

const { Select } = await jiti.import<typeof import("./Select.tsx")>("./Select.tsx");

async function mount(t: TestContext, openOnFocus = true, locked = false) {
  const container = dom.document.createElement("div");
  dom.document.body.appendChild(container);
  const outside = dom.document.createElement("button");
  outside.textContent = "Outside";
  container.appendChild(outside);
  const host = dom.document.createElement("div");
  container.appendChild(host);
  const after = dom.document.createElement("button");
  after.textContent = "After";
  container.appendChild(after);
  const root = createRoot(host as unknown as HTMLElement);
  t.after(async () => {
    await act(async () => root.unmount());
    container.remove();
  });

  const changes: string[] = [];
  function Fixture() {
    const [value, setValue] = useState("alpha");
    const onChange = (next: string) => { changes.push(next); setValue(next); };
    return locked
      ? createElement(Select, {
          value, options: ["alpha", "beta"].map((v) => ({ value: v, label: v })), onChange,
        })
      : createElement(ComboBox, { value, options: ["alpha", "beta"], openOnFocus, onChange });
  }
  await act(async () => root.render(createElement(Fixture)));
  const element = host.querySelector('[role="combobox"]');
  assert.ok(element instanceof dom.HTMLElement);
  const control = element;

  // happy-dom dispatches a click but not the browser's focus default action
  // between mousedown and click. Reproduce that action for mouse selection.
  async function click(element: HappyElement, focusByDefault = true) {
    await act(async () => {
      const shouldFocus = element.dispatchEvent(new dom.MouseEvent("mousedown", {
        bubbles: true, cancelable: true,
      }));
      if (shouldFocus && focusByDefault) element.focus();
      element.dispatchEvent(new dom.MouseEvent("mouseup", { bubbles: true }));
      element.click();
    });
  }
  function option(value: string) {
    const element = [...host.querySelectorAll('[role="option"]')].find(
      (entry) => entry.textContent?.trim() === value,
    );
    assert.ok(element instanceof dom.HTMLElement, `option ${value} visible`);
    return element;
  }
  function caret() {
    const element = host.querySelector('button[aria-label]');
    assert.ok(element instanceof dom.HTMLElement);
    return element;
  }
  function assertOpen(open: boolean) {
    assert.equal(control.getAttribute("aria-expanded"), String(open));
    assert.equal(Boolean(host.querySelector('[role="listbox"]')), open);
  }
  async function key(key: string) {
    await act(async () => control.dispatchEvent(new dom.KeyboardEvent("keydown", {
      key, bubbles: true, cancelable: true,
    })));
  }

  function value() {
    return locked ? control.textContent?.trim() : host.querySelector("input")?.value;
  }

  return { control, outside, after, changes, click, option, caret, assertOpen, key, value, listbox: () => host.querySelector('[role="listbox"]') };
}

test("click-to-open ComboBox closes after mouse selection, keeps input focus and can reopen", async (t) => {
  const box = await mount(t);
  await box.click(box.control);
  box.assertOpen(true);
  await box.click(box.option("beta"));
  assert.equal(box.value(), "beta");
  assert.deepEqual(box.changes, ["beta"]);
  assert.equal(dom.document.activeElement === box.control, true, "focus");
  box.assertOpen(false);

  // Clicking an already-focused field is an intentional request to open it.
  await box.click(box.control);
  box.assertOpen(true);
  // Choosing an already-selected option must also close the list.
  await box.click(box.option("beta"));
  box.assertOpen(false);
  await box.click(box.control);
  await box.click(box.outside);
  box.assertOpen(false);
});

test("keyboard selection closes the list and leaves focus available for further input", async (t) => {
  const box = await mount(t);
  await box.click(box.control);
  await box.key("ArrowDown");
  await box.key("Enter");
  assert.equal(box.value(), "beta");
  assert.deepEqual(box.changes, ["beta"]);
  assert.equal(dom.document.activeElement === box.control, true, "focus");
  box.assertOpen(false);
  await box.key("ArrowDown");
  box.assertOpen(true);
  await box.key("Escape");
  box.assertOpen(false);
});

test("the caret closes and restores input focus from an option", async (t) => {
  const box = await mount(t);
  // The caret opens from an unfocused field.
  await box.click(box.caret());
  box.assertOpen(true);
  await act(async () => box.option("alpha").focus());
  await box.click(box.caret());
  assert.equal(dom.document.activeElement === box.control, true, "focus");
  box.assertOpen(false);
});

test("free-text ComboBox without openOnFocus still closes after selection", async (t) => {
  const box = await mount(t, false);
  await box.click(box.control);
  box.assertOpen(false);
  await box.click(box.caret());
  await box.click(box.option("beta"));
  assert.equal(box.value(), "beta");
  box.assertOpen(false);
});

for (const locked of [false, true]) {
  const name = locked ? "Select" : "ComboBox";
  test(`${name} popup is not in the Tab order and closes when focus leaves`, async (t) => {
    const box = await mount(t, true, locked);
    await box.click(box.control);
    box.assertOpen(true);
    // Browsers can put an overflowing scroll container itself in the Tab order.
    assert.equal(box.listbox()?.getAttribute("tabindex"), "-1");
    assert.equal(box.option("alpha").tabIndex, -1);
    assert.equal(box.option("beta").tabIndex, -1);
    assert.equal(box.control.getAttribute("aria-activedescendant"), box.option("alpha").id);
    assert.ok(box.option("alpha").id);
    await box.key("ArrowDown");
    assert.equal(box.control.getAttribute("aria-activedescendant"), box.option("beta").id);
    assert.equal(dom.document.activeElement === box.control, true, "focus");
    // The browser's normal Tab traversal is covered in a real browser.
    await act(async () => box.after.focus());
    box.assertOpen(false);
    assert.equal(box.control.getAttribute("aria-activedescendant"), null);
    assert.equal(dom.document.activeElement === box.after, true, "focus");
    assert.deepEqual(box.changes, []);
    await box.click(box.control);
    box.assertOpen(true);
    await act(async () => box.outside.focus());
    box.assertOpen(false);
    assert.deepEqual(box.changes, []);
  });

  test(`${name} popup padding does not steal keyboard focus`, async (t) => {
    const box = await mount(t, true, locked);
    await box.click(box.control);
    box.assertOpen(true);
    const listbox = box.listbox();
    assert.ok(listbox instanceof dom.HTMLElement);
    await box.click(listbox);
    assert.equal(dom.document.activeElement === box.control, true, "focus");
    box.assertOpen(true);
    await box.key("Escape");
    box.assertOpen(false);
    assert.deepEqual(box.changes, []);
  });

  test(`${name} pointer selection keeps focus on the control`, async (t) => {
    const box = await mount(t, true, locked);
    // Safari does not focus buttons when clicked by default.
    await box.click(box.control, !locked);
    box.assertOpen(true);
    assert.equal(dom.document.activeElement === box.control, true, "focus");
    const choice = box.option("beta");
    await act(async () => {
      const shouldFocus = choice.dispatchEvent(new dom.MouseEvent("mousedown", {
        bubbles: true, cancelable: true,
      }));
      if (shouldFocus) choice.focus();
    });
    assert.equal(dom.document.activeElement === box.control, true, "focus");
    assert.equal(box.control.getAttribute("aria-expanded"), "true");
    await act(async () => choice.click());
    assert.equal(box.value(), "beta");
    assert.deepEqual(box.changes, ["beta"]);
    box.assertOpen(false);
    assert.equal(dom.document.activeElement === box.control, true, "focus");
  });
}
