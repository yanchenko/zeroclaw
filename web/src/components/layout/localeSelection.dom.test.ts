import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act, createElement } from 'react';
import { Window } from 'happy-dom';
import { translations } from '../../lib/i18n.generated.ts';

const dom = new Window({ url: 'http://localhost/doctor' });
for (const key of [
  'window', 'document', 'navigator', 'localStorage', 'sessionStorage',
  'HTMLElement', 'HTMLInputElement', 'Node', 'Element', 'Event', 'MouseEvent',
  'KeyboardEvent', 'Text', 'MutationObserver', 'ResizeObserver', 'DOMRect',
] as const) {
  Object.defineProperty(globalThis, key, {
    configurable: true,
    writable: true,
    value: key === 'window' ? dom : dom[key as keyof Window],
  });
}
Object.assign(globalThis, {
  React,
  IS_REACT_ACT_ENVIRONMENT: true,
  location: dom.location,
  getComputedStyle: dom.getComputedStyle.bind(dom),
  requestAnimationFrame: dom.requestAnimationFrame.bind(dom),
  cancelAnimationFrame: dom.cancelAnimationFrame.bind(dom),
});
globalThis.fetch = async (input) => {
  const url = typeof input === 'string' ? input : input instanceof URL ? input.href : input.url;
  const path = new URL(url, 'http://localhost').pathname;
  if (path === '/api/auth/methods') {
    return Response.json({ pairing: true, oidc: [], via_relay: false });
  }
  // No live gateway is needed to exercise the actual app header and its
  // locale state. The Doctor page may report its own data as unavailable.
  if (path === '/health') return Response.json({ status: 'ok', require_pairing: true });
  return new Response('{}', { status: 404 });
};

const { createRoot } = await import('react-dom/client');
const { MemoryRouter } = await import('react-router-dom');
const { default: App } = await import('../../App.tsx');
const { SUPPORTED_LOCALES, t } = await import('../../lib/i18n.ts');
const { LOCALE_STORAGE_KEY } = await import('../../contexts/ThemeContext.tsx');
const { setToken } = await import('../../lib/auth.ts');

async function waitFor(predicate: () => boolean) {
  for (let i = 0; i < 20; i++) {
    if (predicate()) return;
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 25)); });
  }
  assert.ok(predicate(), 'expected dashboard UI state');
}

function button(label: string): HTMLButtonElement {
  const element = [...document.querySelectorAll<HTMLButtonElement>('header button')]
    .find(b => b.getAttribute('aria-label') === label || b.textContent?.includes(label));
  assert.ok(element, label);
  return element;
}

test('the real dashboard switches locale and persists it across an app remount', async () => {
  assert.deepEqual(SUPPORTED_LOCALES.map(l => l.code).sort(), Object.keys(translations).sort());
  localStorage.clear();
  setToken('local-test-only-token');
  const container = document.createElement('div');
  document.body.append(container);

  async function mount() {
    const root = createRoot(container);
    await act(async () => {
      root.render(createElement(MemoryRouter, { initialEntries: ['/doctor'] }, createElement(App)));
    });
    await waitFor(() => document.querySelector('header h1') !== null);
    return root;
  }

  let root = await mount();
  try {
    assert.equal(document.querySelector('header h1')?.textContent, 'Doctor');
    await act(async () => { button('Language').click(); });
    await act(async () => { button('Deutsch').click(); });
    assert.equal(document.querySelector('header h1')?.textContent, 'Diagnose');
    assert.equal(localStorage.getItem(LOCALE_STORAGE_KEY), 'de');
    assert.equal(t('common.cancel'), 'Abbrechen');
    assert.equal(t('config.delete_no_refs'), translations.en['config.delete_no_refs']);

    await act(async () => { button('Sprache').click(); });
    await act(async () => { button('Русский').click(); });
    assert.equal(document.querySelector('header h1')?.textContent, 'Диагностика');
    assert.equal(localStorage.getItem(LOCALE_STORAGE_KEY), 'ru');
    assert.equal(t('common.cancel'), 'Отмена');

    await act(async () => { root.unmount(); });
    root = await mount();
    assert.equal(document.querySelector('header h1')?.textContent, 'Диагностика');
    assert.ok(button('Язык'));
  } finally {
    await act(async () => { root.unmount(); });
    localStorage.clear();
    container.remove();
  }
});
