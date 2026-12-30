# ZeroClaw brand artwork

Keep the detailed [README banner](zeroclaw-banner.png) unchanged. It records
the accepted friendly Icy Crab mascot and original ZeroClaw wordmark, as
discussed in [issue #4710](https://github.com/zeroclaw-labs/zeroclaw/issues/4710)
and merged in [PR #7396](https://github.com/zeroclaw-labs/zeroclaw/pull/7396)
by mastwet.

[zeroclaw-mascot.svg](zeroclaw-mascot.svg) is the editable compact
interpretation of that artwork, deliberately without tiny lettering or
detailed crystalline texture. Preserve the ice crown, blue shell, round
glasses, smile and raised claw when modifying the compact mark. The original
banner and the compact SVG serve different scales and are not interchangeable
source files.

[zeroclaw-mascot-monochrome.svg](zeroclaw-mascot-monochrome.svg) is generated
from the compact SVG's silhouette, with transparent lens and mouth details.
It uses `currentColor`, so an inline SVG or a CSS mask can use a light or dark
foreground as appropriate without maintaining separate artwork. The full-color
mark is transparent with both a light interior and dark outline. Desktop
bundles have a dark background tile with extra space around the mark; the
monochrome tray icons retain the existing blue, light blue, red and gray
status meanings.

## Regenerate the derived assets

From the repository root, with Python 3, Pillow and Inkscape available:

```sh
python3 scripts/docs/generate-brand-assets.py
python3 scripts/docs/generate-brand-assets.py --check
```

The checked-in outputs were produced using Python 3.12, Pillow 13.0.0 and
Inkscape 1.4. Use the same render/encoder versions for byte-for-byte
verification. These are development-only tools, not runtime or build
dependencies. The generator updates web and mdBook favicons, the Tauri
splash, desktop packaging icons (PNG, ICO, ICNS), status tray variants, and
the previous square and rectangular logo paths; it does not rebuild the
web application. Preserve these paths for existing consumers.

Review the resulting icons on light and dark backgrounds at 16, 22, 32 and
larger sizes before submitting an artwork change. Do not edit the generated
files independently. The generator does not change the README banner, the
project wordmark, unrelated UI symbols or sponsors' artwork.

The compact mark is an adaptation of the art contributed in PR #7396.
It does not claim a separate trademark license. Preserve the repository's
license notices and the original banner's authorship.
