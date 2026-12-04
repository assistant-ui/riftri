import { access, mkdir, readFile, rm, writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { currentRevision } from "./verify-website.mjs";
import { pages } from "./stage-website-docs.mjs";

const root = fileURLToPath(new URL("../../", import.meta.url));

const installerRoute = {
  src: "/install\\.(?:sh|ps1)",
  headers: {
    "Cache-Control": "public, max-age=300",
    "Content-Type": "text/plain; charset=utf-8",
  },
  continue: true,
};

const markdownRoute = {
  src: "^/index\\.md$",
  headers: {
    "Cache-Control": "public, max-age=300",
    // Display literal Markdown in browsers that don't recognize text/markdown.
    "Content-Type": "text/plain; charset=utf-8",
    "Content-Disposition": "inline; filename=\"index.md\"",
    "X-Content-Type-Options": "nosniff",
  },
  continue: true,
};

// The docs adapter links this stylesheet from every docs page's <head> and
// serves it from its runtime. Finalization also publishes the runtime's exact
// response as a static file with the runtime's own headers, so the CDN answers
// it before Farm's runtime routes would. The adapter marks it immutable at this
// unhashed path; it sits in the lowest cascade layer and the site bundle
// compiles the same theme, so a cached copy from an older adapter cannot
// override the page.
const docsBrowserCssPath = "/__farm_docs/browser.css";

async function publishDocsBrowserCss(outputDirectory, staticDirectory) {
  const runtime = (await import(pathToFileURL(path.join(outputDirectory, "functions/__nitro.func/index.mjs")).href)).default;
  const response = await runtime?.fetch?.(new Request(`https://riftri.dev${docsBrowserCssPath}`));
  const type = response?.headers.get("content-type") ?? "";
  if (response?.status !== 200 || !type.startsWith("text/css")) {
    throw new Error(`docs runtime did not serve ${docsBrowserCssPath} as CSS (HTTP ${response?.status}, ${type || "no content type"})`);
  }
  const file = path.join(staticDirectory, docsBrowserCssPath);
  await mkdir(path.dirname(file), { recursive: true });
  await writeFile(file, Buffer.from(await response.arrayBuffer()));
  const cacheControl = response.headers.get("cache-control");
  return {
    src: "^/__farm_docs/browser\\.css$",
    headers: { ...(cacheControl && { "Cache-Control": cacheControl }), "Content-Type": type },
    continue: true,
  };
}

// Farm.js routes every URL its server answers and serves the branded 404 page
// to the rest itself (`experimental.staticNotFound` in farm.config.ts): docs
// pages, `/api/docs`, Farm's `/.well-known` endpoints, `/mcp`, `llms.txt`, and
// a Markdown answer for any page reach the runtime, and every other URL gets
// `/404.html` from the CDN with status 404. Finalization keeps that route table
// as Farm wrote it and only adds this site's own response headers in front.
const farmNotFoundRoute = { src: "/.*", dest: "/404.html", status: 404 };

// Vercel matches a route's whole path, without regard to case unless it says so.
const routeMatches = (route, pathname) => !route.has && typeof route.src === "string"
  && new RegExp(`^(?:${route.src})$`, route.caseSensitive ? "" : "i").test(pathname);

// Farm.js Infra discovers the app from its public manifest, which only the
// runtime answers.
const farmManifestPath = "/.well-known/farmjs.json";

async function checkFarmManifest(outputDirectory, routes) {
  if (!routes.some((route) => route.dest === "/__nitro" && routeMatches(route, farmManifestPath))) {
    throw new Error(`Farm's routes do not send ${farmManifestPath} to the runtime`);
  }
  const runtime = (await import(pathToFileURL(path.join(outputDirectory, "functions/__nitro.func/index.mjs")).href)).default;
  const response = await runtime?.fetch?.(new Request(`https://riftri.dev${farmManifestPath}`));
  const type = response?.headers.get("content-type") ?? "";
  if (response?.status !== 200 || !type.startsWith("application/json")) {
    throw new Error(`docs runtime did not serve ${farmManifestPath} as JSON (HTTP ${response?.status}, ${type || "no content type"}); keep \`agent.manifest\` on in farm.config.ts`);
  }
}

export async function finalizeStaticWebsite(
  outputDirectory = path.join(root, "website/.vercel/output"),
  { docs = false } = {},
) {
  const configPath = path.join(outputDirectory, "config.json");
  const staticDirectory = path.join(outputDirectory, "static");
  const config = JSON.parse(await readFile(configPath, "utf8"));

  if (config.version !== 3) {
    throw new Error(`expected Vercel Build Output API version 3, received ${config.version}`);
  }

  for (const name of [
    "index.html",
    "index.md",
    "install.sh",
    "install.ps1",
    "robots.txt",
    "sitemap.xml",
    "404/index.html",
    "404.html",
  ]) {
    await access(path.join(staticDirectory, name));
  }

  await writeFile(path.join(staticDirectory, "build-info.json"), `${JSON.stringify({ revision: currentRevision() })}\n`);

  // Without Farm's static 404, an unknown URL would run the server function,
  // or, once this script drops it, get Vercel's unbranded error page.
  const farmRoutes = config.routes ?? [];
  if (JSON.stringify(farmRoutes.at(-1)) !== JSON.stringify(farmNotFoundRoute)) {
    throw new Error("build output does not end with Farm's static 404 route; keep `experimental.staticNotFound` on in farm.config.ts");
  }

  let docsBrowserCssRoute;
  if (docs) {
    // Fail the build if the official adapter runtime or its content is missing.
    await access(path.join(outputDirectory, "functions/__nitro.func/index.mjs"));
    // Farm.js 0.1.0 bundles content beside Nitro's web-format entry point.
    await access(path.join(outputDirectory, "functions/__nitro.func/farm-docs-content/page.md"));
    // Each page's full reference is served at its own `.md` path.
    for (const page of pages) {
      const reference = page.slug ? path.join(staticDirectory, "docs", `${page.slug}.md`) : path.join(staticDirectory, "docs.md");
      await access(reference);
    }
    docsBrowserCssRoute = await publishDocsBrowserCss(outputDirectory, staticDirectory);
    await checkFarmManifest(outputDirectory, farmRoutes);
  } else {
    await rm(path.join(outputDirectory, "functions"), { recursive: true, force: true });
    await rm(path.join(outputDirectory, "nitro.json"), { force: true });
  }

  // Production serves hashed assets `immutable` today, and `verify-website.mjs`
  // checks no asset's Cache-Control, so a change in how the framework emits
  // that route would drop long-term asset caching silently. Fail closed instead.
  if (!farmRoutes.some((route) => route.headers?.["Cache-Control"]?.includes("immutable"))) {
    throw new Error(
      "build output has no immutable asset route; hashed assets would be served without long-term caching",
    );
  }

  const staticConfig = {
    ...config,
    overrides: {
      ...config.overrides,
      "index.html": { path: "" },
      "404/index.html": { path: "404" },
    },
    routes: [
      { src: "^/build-info\\.json$", headers: { "Cache-Control": "no-store", "Content-Type": "application/json" }, continue: true },
      installerRoute,
      markdownRoute,
      docs && {
        src: "^/docs(?:/.*)?\\.md$",
        headers: {
          "Content-Type": "text/plain; charset=utf-8",
          "Content-Disposition": "inline",
          "X-Content-Type-Options": "nosniff",
          "X-Robots-Tag": "noindex",
        },
        continue: true,
      },
      docsBrowserCssRoute,
      // Docs search results carry no cache header of their own; keep browsers
      // and the CDN from storing them. Vercel keeps the headers a function sets
      // over a route's, so the adapter's pages keep their own caching.
      docs && { src: "^/api/docs$", headers: { "Cache-Control": "no-store" }, continue: true },
      // Farm's own table: header and asset routes, the filesystem, the runtime
      // routes (only while the runtime ships), and the static 404 last.
      ...farmRoutes.filter((route) => docs || route.dest !== "/__nitro"),
    ].filter(Boolean),
  };

  await writeFile(configPath, `${JSON.stringify(staticConfig, null, 2)}\n`);
}

if (process.argv[1] && import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href) {
  await finalizeStaticWebsite(undefined, { docs: true });
}
