# CargoPants · Graphite & Orange
A pocket for every app.

Use logos/svg/horizontal-dark.svg on a graphite navigation bar. Use horizontal-light.svg on white. Light and dark describe the intended surface. All logos except the solid variants are transparent. The mono versions use cutouts. Wordmarks are outlined Inter.

Use icons/svg/avatar-square-graphite.svg for a rounded tile, icons/svg/avatar-round-graphite.svg for a circle and full-bleed for platforms that crop their own avatars. The transparent pants work on either theme.

Copy favicon/ together. The browser tab uses a simplified silhouette with larger pocket gaps. Use favicon.svg and favicon.ico for tabs, apple-touch-icon.png for iOS and site.webmanifest for PWA installation.

Use white navigation text, orange active indicators and graphite buttons on the light theme. Reserve orange for accents. The darker active token is for text on white. Import theme/brand.css and apply data-theme="dark" for dark mode.

Marketing artwork retains the outback and server illustration. The dashboard uses the trousers alone.

The dashboard embeds a curated subset from `src/dashboard/brand/`. Its stylesheet follows the system colour preference automatically, and the header stays graphite in both themes. The management API continues to supply the product name.

For the repository, only SVG sources for logos, avatars and marketing art are tracked, plus the production favicon PNG exports and the icons the dashboard embeds (`src/dashboard/brand/`).
