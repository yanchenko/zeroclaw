import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act, createElement, useContext } from 'react';
import { Window } from 'happy-dom';
import type { AccentColor, ThemeContextValue } from './ThemeContext.tsx';
import { colorThemeMap } from './colorThemes.ts';

const dom = new Window({ url: 'http://localhost/' });
Object.assign(globalThis, {
  React,
  window: dom,
  document: dom.document,
  localStorage: dom.localStorage,
  IS_REACT_ACT_ENVIRONMENT: true,
});
const { createRoot } = await import('react-dom/client');
const { ThemeContext, ThemeProvider } = await import('./ThemeContext.tsx');

const otherPresets: AccentColor[] = ['cyan', 'emerald', 'amber', 'rose', 'blue'];
function luminance(hex: string, brightness: number): number {
  assert.match(hex, /^#[0-9a-f]{6}$/i);
  return [1, 3, 5].reduce((sum, start, index) => {
    const value = parseInt(hex.slice(start, start + 2), 16) / 255 * brightness;
    const linear = value <= 0.04045 ? value / 12.92 : ((value + 0.055) / 1.055) ** 2.4;
    return sum + linear * [0.2126, 0.7152, 0.0722][index]!;
  }, 0);
}
function contrast(foreground: string, background: string, brightness = 1): number {
  const values = [foreground, background].map((color) => luminance(color, brightness));
  return (Math.max(...values) + 0.05) / (Math.min(...values) + 0.05);
}

test('effective accent foreground stays legible across presets and restored settings', async () => {
  dom.localStorage.setItem('zeroclaw-theme', JSON.stringify({
    theme: 'dark', accent: 'violet', colorTheme: 'operator-dark',
    uiFont: 'system', monoFont: 'system-mono',
  }));
  let current!: ThemeContextValue;
  function Probe() { current = useContext(ThemeContext); return null; }
  const container = document.createElement('div');
  document.body.appendChild(container);
  let root = createRoot(container);
  const getVar = (name: string) => document.documentElement.style.getPropertyValue(name).trim();
  const assertLegible = (accent: AccentColor) => {
    assert.equal(current.accent, accent);
    // The stylesheet's pre-provider default is the fixed dark foreground.
    const inlineFg = getVar('--color-pc-fg-on-accent');
    const fg = inlineFg || '#0b1220';
    for (const background of ['--pc-accent', '--pc-accent-light']) {
      const bg = getVar(background);
      for (const brightness of [1, 0.95]) {
        const ratio = contrast(fg, bg, brightness);
        assert(ratio >= 4.5,
          `${current.colorTheme} ${current.accent} ${background} at brightness ${brightness}: ${ratio}`);
      }
    }
    // Require an explicit provider override, not the stylesheet fallback.
    assert.equal(inlineFg, accent === 'violet' ? '#000000' : '#0b1220');
  };
  const accentVars = ['--color-pc-fg-on-accent', '--pc-accent', '--pc-accent-light'];
  try {
    await act(async () => { root.render(createElement(ThemeProvider, null, createElement(Probe))); });
    assertLegible('violet');
    const violet = accentVars.map(getVar);
    await act(async () => { current.setColorTheme('nord-dark'); });
    assert.equal(getVar('--pc-text-primary'), colorThemeMap['nord-dark'].vars['--pc-text-primary']);
    assert.deepEqual(accentVars.map(getVar), violet);
    await act(async () => { current.setTheme('light'); });
    assert.equal(current.resolvedTheme, 'light');
    assert.deepEqual(accentVars.map(getVar), violet);
    // Remount with the saved settings and no previous accent values.
    await act(async () => { root.unmount(); });
    accentVars.forEach((name) => document.documentElement.style.removeProperty(name));
    root = createRoot(container);
    await act(async () => { root.render(createElement(ThemeProvider, null, createElement(Probe))); });
    assert.equal(current.accent, 'violet');
    assert.equal(current.resolvedTheme, 'light');
    assert.deepEqual(accentVars.map(getVar), violet);
    // The first switch resets violet's foreground; all remaining presets must stay legible.
    for (const accent of otherPresets) {
      await act(async () => { current.setAccent(accent); });
      assertLegible(accent);
    }
  } finally {
    await act(async () => { root.unmount(); });
    await dom.happyDOM.close();
  }
});
