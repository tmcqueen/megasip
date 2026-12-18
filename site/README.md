# megasip.dev

The MegaSIP website: a landing page and the user docs, built with
[Astro](https://astro.build) and [Starlight](https://starlight.astro.build), and served as
static files from Cloudflare Workers.

```sh
cd site
npm ci
npm run dev        # http://localhost:4321, reloads as you edit
npm run build      # the finished site, in dist/
npm run preview    # serve dist/ locally
```

Node 22.23.4 or newer.

## Where things are

| Path | What |
| --- | --- |
| `src/content/docs/` | Every page, in Markdown or MDX. The folder is the URL: `agents/tools.md` is `/agents/tools/`. |
| `src/content/docs/index.mdx` | The landing page. |
| `astro.config.mjs` | Site title, sidebar order, fonts, social links. A new page needs a line in `sidebar`. |
| `src/components/` | The landing page's pieces (`Hero`, `CallLadder`, `Feature`, `Download`) and `Screenshot`. |
| `src/styles/theme.css` | Colors and type. Blue is SIP signalling, amber is media, throughout. |
| `public/screenshots/` | Screenshots, by name. |
| `public/og.png` | The preview image link unfurls show (1200 x 630). |
| `wrangler.jsonc` | The Cloudflare Worker that serves `dist/` on megasip.dev. |

The docs follow the main `README.md`. When a feature changes there, change its page here in
the same pull request.

## Screenshots

`<Screenshot name="debug-ladder" … />` shows `public/screenshots/debug-ladder.png`. The
files there now are placeholders; replace each with the real capture under the same name.
Taller-than-wide shots are shown at most 22rem wide. Capture at 2x scale, and update
`width` and `height` where the shot is used if its shape differs much from the placeholder's.

## Deploying

The site is a Worker with static assets only (no Worker code). `wrangler.jsonc` attaches
the `megasip.dev` custom domain on deploy, which works because the zone is on the same
Cloudflare account.

**Automatic (recommended):** connect the repository with Workers Builds. In the Cloudflare
dashboard, Workers & Pages > Create > Import a repository, pick `tmcqueen/megasip`, then set:

- Project name: `megasip-site` (must match `name` in `wrangler.jsonc`)
- Root directory: `site`
- Build command: `npm run build`
- Deploy command: `npx wrangler deploy`
- Build watch paths: include `site/*`, so Rust-only changes don't rebuild the site

Every push to `main` then deploys, and pull requests get preview URLs.

**By hand:**

```sh
cd site
npx wrangler login
npm run deploy     # astro build && wrangler deploy
```

The `Site` GitHub workflow only builds the site, to catch broken pages on pull requests; it
doesn't deploy.
