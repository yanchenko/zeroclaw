import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act, createElement, useContext } from 'react';
import { Window } from 'happy-dom';
import type { AccentColor, ThemeContextValue } from './ThemeContext.tsx';
import { colorThemes } from './colorThemes.ts';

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

const presets: AccentColor[] = ['cyan', 'violet', 'emerald', 'amber', 'rose', 'blue'];
const rgb = (hex: string) => {
  assert.match(hex, /^#[0-9a-f]{6}$/i);
  return [1, 3, 5].map((start) => parseInt(hex.slice(start, start + 2), 16) / 255);
};
function luminance(channels: number[]): number {
  return channels.reduce((sum, value, index) => {
    const linear = value <= 0.04045 ? value / 12.92 : ((value + 0.055) / 1.055) ** 2.4;
    return sum + linear * [0.2126, 0.7152, 0.0722][index]!;
  }, 0);
}
function contrast(foreground: string, background: string, brightness = 1): number {
  const values = [foreground, background].map((color) =>
    luminance(rgb(color).map((channel) => channel * brightness)),
  );
  return (Math.max(...values) + 0.05) / (Math.min(...values) + 0.05);
}

test('effective accent foreground stays legible across palettes, accent switches and restored settings', async () => {
  dom.localStorage.setItem('zeroclaw-theme', JSON.stringify({
    theme: 'dark',
    accent: 'violet',
    colorTheme: 'operator-dark',
    uiFont: 'system',
    monoFont: 'system-mono',
  }));
  let current!: ThemeContextValue;
  function Probe() { current = useContext(ThemeContext); return null; }
  const container = document.createElement('div');
  document.body.appendChild(container);
  let root = createRoot(container);
  const getVar = (name: string) => document.documentElement.style.getPropertyValue(name).trim();
  const assertLegible = () => {
    // The stylesheet's pre-provider default is the fixed dark foreground.
    const fg = getVar('--color-pc-fg-on-accent') || '#0b1220';
    for (const background of ['--pc-accent', '--pc-accent-light']) {
      const bg = getVar(background);
      for (const brightness of [1, 0.95]) {
        const ratio = contrast(fg, bg, brightness);
        assert(ratio >= 4.5,
          `${current.colorTheme} ${current.accent} ${background} at brightness ${brightness}: ${ratio}`);
      }
    }
    // Preserve the appearance of all already compliant presets.
    if (current.accent !== 'violet') assert.equal(fg, '#0b1220', current.accent);
  };
  try {
    await act(async () => { root.render(createElement(ThemeProvider, null, createElement(Probe))); });
    assertLegible();
    for (const theme of colorThemes) {
      await act(async () => { current.setColorTheme(theme.id); });
      assert.equal(getVar('--pc-text-primary'), theme.vars['--pc-text-primary']);
      for (const accent of presets) {
        await act(async () => { current.setAccent(accent); });
        assertLegible();
      }
    }
    await act(async () => { current.setAccent('violet'); });
    await act(async () => { current.setTheme('light'); });
    assertLegible();
    // A new provider instance restores saved accent and scheme, not the previous CSS value.
    await act(async () => { root.unmount(); });
    document.documentElement.style.removeProperty('--color-pc-fg-on-accent');
    root = createRoot(container);
    await act(async () => { root.render(createElement(ThemeProvider, null, createElement(Probe))); });
    assert.equal(current.accent, 'violet');
    assertLegible();
    await act(async () => { current.setAccent('cyan'); });
    assertLegible();
  } finally {
    await act(async () => { root.unmount(); });
    await dom.happyDOM.close();
  }
});
