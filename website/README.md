# Riftri website

The Riftri product site is a Farm.js application. The page at `/`
has a hero with the copyable installer command, a storage-model overview, a
worktree disk-usage comparison, a three-step get-started section, and a compact
FAQ about manual COW copies, Git behavior, storage, activation, and recovery; deeper
concepts, safety, lifecycle, and compatibility material is available at `/docs`
and in the repository documentation and Markdown overview described below.

## Documentation site

`/docs` uses `@farming-labs/docs`, the official `@farming-labs/farmjs` adapter,
and its pixel-border theme. `docs.config.ts` owns the grouped sidebar, search,
table of contents, copy actions, and dark theme. `src/app/docs-theme.css`
adapts those components to the homepage's Geist typography, orange accents,
square controls, and dashed borders. The docs adapter disables AI chat,
telemetry, and MCP. Reading and searching the docs requires no API key.

To collect server request metrics, set `FARMJS_API_KEY` in the Riftri Vercel
project's Production environment. Use a Farm **Site analytics** key scoped to
the Assistant UI organization's **riftri** project and **Production**. Redeploy,
open a dynamic page such as `/docs`, and check the project's Production activity.
The homepage, installers, and other files served directly by the CDN bypass the
Farm.js server. Removing the key and redeploying stops collection.

There are two reading paths for every topic:

- Public guides live in `content/guides/`, with the introduction in
  `content/introduction.md`. Keep them short: the task, useful commands,
  essential limits, and a next step. A test caps each source at 450 words.
- Full technical references remain in `../docs/` (the overview uses `../README.md`).
  Each is published in full at `/docs/<topic>.md`; the introduction uses
  `/docs.md`, which also links to every topic's full reference.

`content/docs.json` pairs each public `content` file with its full `source`.
`pnpm run stage` generates the public pages in ignored `src/app/docs/` and the
full-reference companions in ignored `public/docs/<topic>.md` (plus
`public/docs.md` for the introduction). It rewrites links, adds a right-aligned
`View .md` / `Copy .md` action row, and links public edits to the concise source
file. The full references link to the canonical technical source, with
cross-references pointing to other full references. Do not edit generated files.
When product behavior changes, update both authored sources.

Only public guides enter the sidebar, search index, and sitemap. Full references
are static plain text, served inline with `nosniff` and `X-Robots-Tag: noindex`.
Benchmark reports, allocation evidence, and design-decision logs remain linked
on GitHub rather than becoming extra public pages.
The pinned adapter globs every Markdown file in the project into its page
module map and has no option to scope it. A narrow Vite transform in
`farm.config.ts` restricts that map to `src/app/docs` so source copies and full
agent references never enter browser JavaScript. Revisit that guarded
workaround when upgrading the adapter; browser tests check that reference-only
content is absent from the shipped scripts.
`src/components/docs-shell.tsx` is the adapter's docs page shell; it turns
`Copy .md` into a clipboard copy of the page's full `.md` and falls back to
opening it. The theme's built-in copy button stays disabled because it renders
a separate button and silently does nothing when the clipboard is unavailable.
Each sidebar entry also names a Lucide icon in `content/docs.json`.
Staging regenerates `content/docs-icons.json` as SVG strings for the adapter;
it also generates small action-icon masks in `public/docs-icons/`. The icon
library and SVG renderer run at build time, not in the browser.
Use `node scripts/stage-doc-icons.mjs --check` to check the generated registry.
After editing a canonical Markdown file during development, rerun `pnpm run stage`.
After changing `docs.config.ts`, restart the dev server.

The build keeps the adapter's Vercel function, and Farm.js decides what reaches
it (`experimental.staticNotFound` in `farm.config.ts`). Farm's route table sends
the paths its server answers to the function: public `/docs` pages, their
Markdown mirrors, `/api/docs` search, and Farm's well-known endpoints under
`/.well-known/`, including the app manifest at `/.well-known/farmjs.json` that
Farm.js Infra reads to find the site's tools. Every other URL gets the branded
404 page (`notFound.component`) from the CDN as Farm's built `404.html`, with
status 404. Static files, agent companions included, resolve before the function.
Finalization keeps Farm's table as written and only adds this site's own
response headers in front of it; it fails if Farm stops emitting the static 404
route or the function stops serving the manifest.
Every docs page also links the adapter's `/__farm_docs/browser.css`, a
lowest-layer copy of the theme CSS the site bundle already compiles.
Finalization publishes the runtime's response as a static file with the
runtime's immutable caching, so the CDN answers it without running the function.
The browser suite fails on any same-origin 4xx while loading docs pages, and
`pnpm verify:production` checks every stylesheet the deployed docs link.
Docs pages carry the adapter's own cache headers: Vercel keeps the headers a
function sets over a route's. Search results set none, so finalization marks
them `no-store`. `pnpm preview:static` now previews both parts of this
finalized output; it imports the built function, not the source dev server.
`RIFTRI_PREVIEW_PORT` overrides the default preview/browser-test port.

`pnpm run stage && pnpm generate` refreshes Farm's route types when the page map
changes; commit them with the sitemap that staging rewrites. CI stages, runs
`farm generate --check`, and fails if either committed file is stale. Browser
tests exercise every generated page, Markdown mirrors, search, copying, sidebar
navigation, and responsive layout.

The visual system keeps Riftri's dark canvas and orange accent, with a shared
page frame, fine stacked section rules, and a plain dark surface behind the storage
example. Self-hosted Geist Sans carries the headings and body; Geist Mono is
reserved for navigation, commands, diagrams, and metadata. The compact header
wraps onto two rows on phones without hiding links behind a menu. Its section
links and the skip link transfer keyboard focus to named destinations; keep
those destinations out of the normal tab order with `tabIndex={-1}`.

The hero's `[ WORKTREE EXAMPLE ]` figure and the four stages of
`[ FROM TREE TO WORKSPACE ]` are SVG drawings rendered by client components
(`storage-figure.tsx` and `materialization-track.tsx`) that share the projection
and frame clock in `figure-kit.ts`. The hero loop lifts three worktrees off one
immutable base and copies single edited blocks up into them; it runs only while
it is on screen and holds while a worktree is pointed at. The stage drawings
follow the backend name's own CSS animation clock, so they always match the name
shown. Under reduced motion both draw their finished pose and never start a frame
loop. The block counts illustrate the storage model; they are not measured data.

The FAQ at `/#faq` uses native `details` disclosures so answers remain usable
without JavaScript. The first answer is open initially; readers can open several
answers to compare them. Keep its capability claims aligned with the roadmap.

`public/index.md` is the plain-Markdown overview served at `https://riftri.dev/index.md`.
It covers setup, internals, supported backends, lifecycle, and benchmark context,
with absolute links to the detailed GitHub documentation. Keep it in sync with
product changes and add newly stored technical docs to its documentation index.
The hero installer has a compact `.md` link beside its copy button, with a
descriptive accessible label. It navigates to `https://riftri.dev/index.md` in the same browser
tab, without a download attribute; the footer also opens the raw file. Neither adds a
separate guide section. Static output finalization requires the file and serves it as
`text/plain; charset=utf-8`, with an inline `index.md` filename and `nosniff`.
The response is the unchanged `.md` file, not HTML. Plain-text handling preserves
literal Markdown in standard browsers. Embedded viewers may flatten whitespace
even when the server returns the correct content type.
`node --test package/test/website-markdown.test.js package/test/website-static-output.test.js`
checks document coverage, local GitHub targets, and output configuration.
The guide's star request is optional; agents must have
explicit user approval before starring on someone's behalf.

Development and production builds copy the canonical `../package/install.sh`
and `../package/install.ps1` to `public/`, serving them at `/install.sh` and
`/install.ps1`. Do not edit those generated
copies. Deploy from the repository with `website` as the app directory so the
staging script can access `package/`. The public site and copyable installation
commands use `https://riftri.dev` on the existing `assistant-ui/riftri`
Vercel project, with DNS managed by Cloudflare. The Windows/manual guide links
to the repository's installation documentation.

Website development requires Node.js 22.13 or newer (CI uses Node.js 26),
matching Farm.js core and CLI 0.2. This does not change the npm launcher's
Node.js requirement.

```console
$ pnpm install
$ pnpm dev
```

Sharing metadata points to the canonical `https://riftri.dev/` homepage and a
1200×630 PNG card at `/og.png`. Edit `assets/og.svg` and run
`pnpm generate:sharing-card` to regenerate the committed PNG. No image server is needed.

Quality checks (including browser-test TypeScript):

```console
$ pnpm exec farm generate --check
$ pnpm type-check
$ pnpm build
```

The `/#savings` section visualizes the historical assistant-ui experiment in
`../docs/benchmarks/assistant-ui-ten-agents-2026-09-12.md`. Its raw allocation
measurements live in `src/data/space-savings.json`; the chart derives MiB,
saved bytes, and bar proportions from those values. Keep the benchmark version,
APFS scope, and dependency exclusions visible. A direct benchmark link keeps
the full timing comparison, fixture details, and methodology accessible.
`node --test package/test/website-savings.test.js` from the repository root
checks the displayed dataset against the source report. This is not a live
benchmark or a claim about the latest release's performance.
Only the Riftri backend name cycles: APFS, Linux reflink, and ReFS. The graph
and numbers stay fixed to the recorded APFS reference measurement; the rotating
names describe platform support, not additional measured results. Clicking
the backend name pauses or resumes its animation. Reduced-motion preferences
show a static label, with all supported backends available to screen readers.

Browser regression coverage runs against the finalized production output:

```console
$ pnpm exec playwright install chromium
$ pnpm build
$ pnpm test:browser
```

The suite checks desktop, tablet, and phone layouts, keyboard navigation,
clipboard success/retry/repeated-click timing, diagram motion controls,
Windows setup, sharing metadata, and inline Markdown navigation. Its Markdown
navigation test routes the canonical URL to the local build's exact response,
so CI does not depend on the public deployment. Screenshots and failure traces
are retained in `test-results/` and uploaded by CI. Run `pnpm preview:static`
to inspect that same build at `http://127.0.0.1:4318` without a dev server.
The preview follows the finalized route table in Vercel's order: the routes
before the filesystem, static files with their overrides, then Farm's runtime
routes and its static 404, including that page's status, HTML body, and HEAD
behavior. It is a preview of this site's hybrid output, not a general Vercel
routing emulator.

## Automatic deployment

Every push to `main` runs the `Website deploy` workflow, which installs, type
checks, builds, publishes the prebuilt output to production, and then verifies
the public site. It is the normal way the site ships; the manual command below
remains for local recovery.

The workflow needs three repository secrets and skips itself with a warning
until all three exist, so it is inert rather than failing every push:

| Secret | Where it comes from |
| --- | --- |
| `VERCEL_TOKEN` | Vercel account settings → Tokens, scoped to `assistant-ui` |
| `VERCEL_ORG_ID` | `vercel link` writes it to `website/.vercel/project.json` as `orgId` |
| `VERCEL_PROJECT_ID` | the same file, as `projectId` |

`website/.vercel/` is gitignored, so read those two values locally once and copy
them into the repository secrets. Deploys are serialized by a concurrency group
so an older commit cannot finish after a newer one and republish stale content.

If the Vercel Git integration is connected to this repository instead, Vercel
builds each push itself. Use one path or the other; running both deploys the
same commit twice.

To publish the tested site manually from this directory:

```console
$ vercel link --yes --project riftri --scope assistant-ui
$ vercel pull --yes --environment=production --scope assistant-ui
$ pnpm deploy:production
```

Use a clean, committed checkout. The deployment command type-checks, builds,
runs the existing Chromium suite, publishes the exact tested output, and runs
`pnpm verify:production`. The public `/build-info.json` records the build's Git
revision. Verification compares it with the checkout and checks the homepage,
inline Markdown, byte-identical installers and public assets, and branded 404.
A failed verification exits nonzero; it does not silently roll back or redeploy.

The Farm.js build already generates Vercel Build Output API artifacts under
`.vercel/output`. Keep the downloaded project settings and environment files
under the ignored `.vercel` directory; never commit them. Verify `/install.sh`
over ordinary unauthenticated HTTPS after deployment, not a protected preview
or a Vercel authentication-bypass URL. Publishing the site does not merge a PR
or publish a new CLI release.
