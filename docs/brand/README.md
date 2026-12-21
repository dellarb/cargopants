# CargoPants brand assets

**A pocket for every app.**  
Self-hosted application platform for PocketBase.

The marks are editable vector redraws of the approved concept. The vector outback illustration is a simplified interpretation, not a pixel-identical trace. The approved reference board is included unchanged.

| Use | Recommended file |
|---|---|
| App header on light surfaces | logos/svg/horizontal-light.svg |
| App header on dark surfaces | logos/svg/horizontal-dark.svg |
| Login / splash screen | logos/svg/stacked-light.svg (or dark) |
| Compact mark | logos/svg/mark-light.svg (or dark) |
| Square avatar | icons/png/avatar-square-teal-512.png |
| Round avatar | icons/png/avatar-round-teal-512.png |
| Browser favicon | favicon/favicon.svg and favicon/favicon.ico |
| Apple touch icon | favicon/apple-touch-icon.png |
| PWA icons | favicon/site.webmanifest and PNG files |
| GitHub README | marketing/readme-banner.svg or .png |
| Social sharing | marketing/social-card.png |

## Variants

- Light and dark refer to the surface the transparent artwork is designed for.
- Mono-dark and mono-white are single-color alternatives.
- Solid variants intentionally include a background.
- Round avatars and rounded squares have transparent corners. Transparent icon variants have no tile.
- PNGs are rendered natively from SVGs with alpha transparency rather than upscaled from a raster source.
- SVG wordmarks are outlined Inter glyphs, requiring no installed font.
- The favicon reduces stitching detail for small-size readability.
- Use the palette and CSS theme tokens in theme/. Orange is best reserved for accents rather than small text.

## Principles

Use the compact pocket/database mark inside the application. Reserve the landscape for marketing, documentation and README artwork. Preserve proportions and clear space. Do not introduce a CP monogram.

The dashboard embeds a curated subset from `src/dashboard/brand/` (D117); this folder is the full source set for docs, the README and sharing.

The pre-rendered logo and avatar PNG sizes are not copied here; render them from the SVGs, or take them from the original brand archive.
