const assert = require("node:assert/strict");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { test } = require("node:test");

// Like the real runtime, the fixture serves the docs adapter's stylesheet as
// CSS and Farm's public app manifest as JSON, and nothing else.
const docsRuntime = `export default { fetch: (request) => {
  const { pathname } = new URL(request.url);
  if (pathname === "/__farm_docs/browser.css") return new Response("@layer farm-docs-adapter{}", { headers: { "Content-Type": "text/css; charset=utf-8", "Cache-Control": "public, max-age=31536000, immutable" } });
  if (pathname === "/.well-known/farmjs.json") return Response.json({ schemaVersion: 1 });
  return new Response("missing", { status: 404 });
} };`;

// The shape of the route table Farm.js 0.2 writes with
// `experimental.staticNotFound`: what its server answers goes to the runtime,
// and every other URL gets the built 404 page.
const markdownAccept = [{ type: "header", key: "accept", value: ".*text/(?:markdown|plain).*" }];
const farmRuntimeRoute = { src: "^(?:/docs/?|/|/api(?:/.*)?|/\\.well-known(?:/.*)?|/mcp(?:/.*)?|/docs(?:/.*)?|/api/docs(?:/.*)?|/__farm_docs/browser\\.css/?|/.*\\.md)$", dest: "/__nitro" };
const farmNotFoundRoute = { src: "/.*", dest: "/404.html", status: 404 };
const farmRoutes = [
  { src: "^(?:/404|/)$", has: markdownAccept, dest: "/__nitro" },
  { headers: { "cache-control": "public, max-age=0, must-revalidate", Link: '</index.md>; rel="alternate"; type="text/markdown"' }, src: "/" },
  { src: "^/assets/(.*)$", headers: { "Cache-Control": "public, max-age=31536000, immutable" }, continue: true },
  { handle: "filesystem" },
  farmRuntimeRoute,
  { src: "/.*", has: markdownAccept, dest: "/__nitro" },
  farmNotFoundRoute,
];
const staticFiles = ["index.html", "index.md", "install.sh", "install.ps1", "robots.txt", "sitemap.xml", "404/index.html", "404.html"];

// A complete docs build output whose runtime is `runtimeSource`.
async function docsOutput(t, runtimeSource, routes = farmRoutes) {
  const output = fs.mkdtempSync(path.join(os.tmpdir(), "riftri-docs-runtime-output-"));
  t.after(() => fs.rmSync(output, { recursive: true, force: true }));
  fs.mkdirSync(path.join(output, "static/404"), { recursive: true });
  for (const name of staticFiles) fs.writeFileSync(path.join(output, "static", name), name);
  fs.writeFileSync(path.join(output, "config.json"), JSON.stringify({ version: 3, framework: { version: "3" }, routes }));
  const runtime = path.join(output, "functions/__nitro.func");
  fs.mkdirSync(path.join(runtime, "farm-docs-content"), { recursive: true });
  fs.writeFileSync(path.join(runtime, "index.mjs"), runtimeSource);
  fs.writeFileSync(path.join(runtime, "farm-docs-content/page.md"), "# Docs");
  const { pages } = await import("../scripts/stage-website-docs.mjs");
  for (const page of pages) {
    const reference = page.slug ? path.join(output, "static/docs", `${page.slug}.md`) : path.join(output, "static/docs.md");
    fs.mkdirSync(path.dirname(reference), { recursive: true });
    fs.writeFileSync(reference, "# Full reference");
  }
  return output;
}

test("website finalization preserves installers and Markdown without a server runtime", async (t) => {
  const output = fs.mkdtempSync(path.join(os.tmpdir(), "riftri-static-site-"));
  t.after(() => fs.rmSync(output, { recursive: true, force: true }));

  fs.mkdirSync(path.join(output, "static"), { recursive: true });
  fs.mkdirSync(path.join(output, "functions", "__nitro.func"), { recursive: true });
  const markdown = "# Riftri\n\n## Installation\n\n```sh\ncurl -fsSL https://riftri.dev/install.sh | bash\n```\n";
  fs.mkdirSync(path.join(output, "static", "404"));
  for (const name of staticFiles) {
    fs.writeFileSync(path.join(output, "static", name), name === "index.md" ? markdown : name);
  }
  fs.writeFileSync(path.join(output, "nitro.json"), "{}");
  fs.writeFileSync(path.join(output, "config.json"), JSON.stringify({ version: 3, routes: farmRoutes }));

  const { finalizeStaticWebsite } = await import("../scripts/finalize-static-website.mjs");
  await finalizeStaticWebsite(output);

  assert.equal(fs.existsSync(path.join(output, "functions")), false);
  assert.equal(fs.existsSync(path.join(output, "nitro.json")), false);
  const config = JSON.parse(fs.readFileSync(path.join(output, "config.json"), "utf8"));
  assert.equal(config.version, 3);
  const { currentRevision } = await import("../scripts/verify-website.mjs");
  assert.deepEqual(JSON.parse(fs.readFileSync(path.join(output, "static/build-info.json"), "utf8")), { revision: currentRevision() });
  assert.equal(config.routes.find((route) => route.src === "^/build-info\\.json$").headers["Cache-Control"], "no-store");
  assert.deepEqual(config.overrides, {
    "index.html": { path: "" },
    "404/index.html": { path: "404" },
  });
  assert.ok(config.routes.some((route) => route.handle === "filesystem"));
  assert.ok(config.routes.some((route) => route.src === "/install\\.(?:sh|ps1)"));
  assert.deepEqual(config.routes.find((route) => route.src === "^/index\\.md$"), {
    src: "^/index\\.md$",
    headers: {
      "Cache-Control": "public, max-age=300",
      "Content-Type": "text/plain; charset=utf-8",
      "Content-Disposition": "inline; filename=\"index.md\"",
      "X-Content-Type-Options": "nosniff",
    },
    continue: true,
  });
  assert.equal(fs.readFileSync(path.join(output, "static/index.md"), "utf8"), markdown);
  // Without the runtime, Farm's routes to it go; its static 404 stays last.
  assert.ok(config.routes.every((route) => route.dest !== "/__nitro"));
  assert.deepEqual(config.routes.slice(-3), [farmRoutes[2], { handle: "filesystem" }, farmNotFoundRoute]);
});

test("finalization refuses a build without Farm's static 404 route", async (t) => {
  // Farm.js without `experimental.staticNotFound` sends every other URL to
  // the runtime. Keeping that would run the function for every unknown URL;
  // dropping it would leave Vercel's unbranded error page.
  for (const routes of [
    [farmRoutes[2], { handle: "filesystem" }, { src: "/(.*)", dest: "/__nitro" }],
    farmRoutes.slice(0, -1),
  ]) {
    const output = await docsOutput(t, docsRuntime, routes);
    const before = fs.readFileSync(path.join(output, "config.json"), "utf8");
    const { finalizeStaticWebsite } = await import("../scripts/finalize-static-website.mjs");
    await assert.rejects(finalizeStaticWebsite(output, { docs: true }), /static 404 route; keep `experimental\.staticNotFound` on/);
    assert.equal(fs.readFileSync(path.join(output, "config.json"), "utf8"), before);
    assert.ok(fs.existsSync(path.join(output, "functions/__nitro.func/index.mjs")));
  }
});

test("website finalization rejects a build missing its crawler files", async (t) => {
  const output = fs.mkdtempSync(path.join(os.tmpdir(), "riftri-static-seo-"));
  t.after(() => fs.rmSync(output, { recursive: true, force: true }));
  fs.mkdirSync(path.join(output, "static"));
  fs.mkdirSync(path.join(output, "functions"));
  for (const name of ["index.html", "index.md", "install.sh", "install.ps1"]) {
    fs.writeFileSync(path.join(output, "static", name), name);
  }
  fs.writeFileSync(path.join(output, "config.json"), JSON.stringify({ version: 3 }));
  const { finalizeStaticWebsite } = await import("../scripts/finalize-static-website.mjs");
  await assert.rejects(finalizeStaticWebsite(output), { code: "ENOENT" });
  assert.ok(fs.existsSync(path.join(output, "functions")));
});

test("website finalization rejects a build missing its Markdown guide before cleanup", async (t) => {
  const output = fs.mkdtempSync(path.join(os.tmpdir(), "riftri-static-markdown-"));
  t.after(() => fs.rmSync(output, { recursive: true, force: true }));
  fs.mkdirSync(path.join(output, "static"));
  fs.mkdirSync(path.join(output, "functions"));
  for (const name of ["index.html", "install.sh", "install.ps1"]) {
    fs.writeFileSync(path.join(output, "static", name), name);
  }
  fs.writeFileSync(path.join(output, "config.json"), JSON.stringify({ version: 3 }));
  const { finalizeStaticWebsite } = await import("../scripts/finalize-static-website.mjs");
  await assert.rejects(finalizeStaticWebsite(output), { code: "ENOENT" });
  assert.ok(fs.existsSync(path.join(output, "functions")));
});

test("finalization refuses a build with no immutable asset route", async (t) => {
  // Finalization finds the asset route by searching for the literal
  // "immutable". If the framework changed how it emits that header, long-term
  // caching would vanish from production with no error anywhere:
  // verify-website.mjs checks no asset's Cache-Control. riftri.dev serves
  // hashed assets immutable today.
  const output = fs.mkdtempSync(path.join(os.tmpdir(), "riftri-cache-output-"));
  t.after(() => fs.rmSync(output, { recursive: true, force: true }));
  fs.mkdirSync(path.join(output, "static/404"), { recursive: true });
  for (const name of staticFiles) fs.writeFileSync(path.join(output, "static", name), name);
  // An asset route that caches for a year but drops the immutable directive:
  // present, plausible, and invisible to the search this script relies on.
  fs.writeFileSync(
    path.join(output, "config.json"),
    JSON.stringify({
      version: 3,
      routes: [
        {
          src: "^/assets/(.*)$",
          headers: { "Cache-Control": "public, max-age=31536000" },
          continue: true,
        },
        { handle: "filesystem" },
        farmNotFoundRoute,
      ],
    }),
  );
  const { finalizeStaticWebsite } = await import("../scripts/finalize-static-website.mjs");

  await assert.rejects(
    finalizeStaticWebsite(output, { docs: false }),
    /no immutable asset route/,
  );
});

test("website build always runs static output finalization", () => {
  const root = path.resolve(__dirname, "../..");
  const { scripts } = JSON.parse(
    fs.readFileSync(path.join(root, "website/package.json"), "utf8"),
  );
  assert.match(scripts.build, /farm build && node \.\.\/package\/scripts\/finalize-static-website\.mjs$/);
});

test("docs finalization keeps Farm's route table behind the site's own headers", async (t) => {
  const output = fs.mkdtempSync(path.join(os.tmpdir(), "riftri-docs-output-"));
  t.after(() => fs.rmSync(output, { recursive: true, force: true }));
  fs.mkdirSync(path.join(output, "static/404"), { recursive: true });
  for (const name of staticFiles) fs.writeFileSync(path.join(output, "static", name), name);
  fs.writeFileSync(path.join(output, "config.json"), JSON.stringify({ version: 3, framework: { version: "3" }, routes: farmRoutes }));
  const { finalizeStaticWebsite } = await import("../scripts/finalize-static-website.mjs");
  await assert.rejects(finalizeStaticWebsite(output, { docs: true }), { code: "ENOENT" });
  const runtime = path.join(output, "functions/__nitro.func");
  // Farm.js 0.1.0 places content beside the web-format Nitro entry point.
  fs.mkdirSync(path.join(runtime, "farm-docs-content"), { recursive: true });
  fs.writeFileSync(path.join(runtime, "index.mjs"), docsRuntime);
  fs.writeFileSync(path.join(runtime, "farm-docs-content/page.md"), "# Docs");
  await assert.rejects(finalizeStaticWebsite(output, { docs: true }), { code: "ENOENT" });
  const { pages } = await import("../scripts/stage-website-docs.mjs");
  for (const page of pages) {
    const reference = page.slug
      ? path.join(output, "static/docs", `${page.slug}.md`)
      : path.join(output, "static/docs.md");
    fs.mkdirSync(path.dirname(reference), { recursive: true });
    fs.writeFileSync(reference, "# Full reference");
  }
  await finalizeStaticWebsite(output, { docs: true });
  assert.ok(fs.existsSync(path.join(runtime, "index.mjs")));
  const config = JSON.parse(fs.readFileSync(path.join(output, "config.json")));
  assert.deepEqual(config.framework, { version: "3" });
  // Farm's table follows unchanged: its runtime routes for docs, search, and
  // the `/.well-known` endpoints, then the static 404 for every other URL.
  // The site adds no runtime route of its own.
  const farmStart = config.routes.length - farmRoutes.length;
  assert.deepEqual(config.routes.slice(farmStart), farmRoutes);
  assert.ok(config.routes.slice(0, farmStart).every((entry) => entry.continue === true && !entry.dest));
  const markdownRoute = config.routes.find((entry) => entry.headers?.["Content-Disposition"] === "inline");
  assert.equal(markdownRoute.headers["Content-Type"], "text/plain; charset=utf-8");
  assert.equal(markdownRoute.headers["X-Content-Type-Options"], "nosniff");
  assert.equal(markdownRoute.continue, true);
  // The reference `.md` files reuse the general Markdown route, which also
  // carries the noindex header; there is no separate agent.md route.
  assert.equal(markdownRoute.headers["X-Robots-Tag"], "noindex");
  assert.ok(!config.routes.some((entry) => entry.src === "^/docs(?:/.*)?/agent\\.md$"));
  for (const url of ["/docs.md", "/docs/cli.md", "/docs/benchmarks/assistant-ui.md"]) assert.ok(new RegExp(markdownRoute.src).test(url));
  for (const url of ["/docs", "/docs/cli", "/api/docs", "/docs-unrelated.md"]) assert.ok(!new RegExp(markdownRoute.src).test(url));
  // Every docs page links the adapter's stylesheet. The CDN serves a static
  // copy before Farm's runtime route for it would run the function.
  assert.equal(fs.readFileSync(path.join(output, "static/__farm_docs/browser.css"), "utf8"), "@layer farm-docs-adapter{}");
  const stylesheetRoute = config.routes.find((entry) => entry.src === "^/__farm_docs/browser\\.css$");
  assert.deepEqual(stylesheetRoute, {
    src: "^/__farm_docs/browser\\.css$",
    headers: { "Cache-Control": "public, max-age=31536000, immutable", "Content-Type": "text/css; charset=utf-8" },
    continue: true,
  });
  assert.ok(config.routes.indexOf(stylesheetRoute) < config.routes.findIndex((entry) => entry.handle === "filesystem"));
});

test("docs finalization fails closed when the runtime does not serve the docs stylesheet", async (t) => {
  const output = await docsOutput(t, 'export default { fetch: () => new Response("missing", { status: 404 }) };');
  const { finalizeStaticWebsite } = await import("../scripts/finalize-static-website.mjs");
  await assert.rejects(finalizeStaticWebsite(output, { docs: true }), /browser\.css as CSS \(HTTP 404/);
  assert.ok(!fs.existsSync(path.join(output, "static/__farm_docs")));
});

test("docs finalization fails closed when Farm's routes do not reach its app manifest", async (t) => {
  // Farm.js Infra discovers the app from it, and only the runtime answers it.
  const routes = farmRoutes.map((entry) => entry === farmRuntimeRoute
    ? { ...entry, src: entry.src.replace("|/\\.well-known(?:/.*)?", "") }
    : entry);
  assert.notDeepEqual(routes, farmRoutes);
  const output = await docsOutput(t, docsRuntime, routes);
  const { finalizeStaticWebsite } = await import("../scripts/finalize-static-website.mjs");
  await assert.rejects(finalizeStaticWebsite(output, { docs: true }), /routes do not send \/\.well-known\/farmjs\.json to the runtime/);
});

test("docs finalization fails closed when the runtime does not serve Farm's app manifest", async (t) => {
  const output = await docsOutput(t, `export default { fetch: (request) => new URL(request.url).pathname === "/__farm_docs/browser.css"
    ? new Response("@layer farm-docs-adapter{}", { headers: { "Content-Type": "text/css; charset=utf-8" } })
    : new Response("missing", { status: 404 }) };`);
  const before = fs.readFileSync(path.join(output, "config.json"), "utf8");
  const { finalizeStaticWebsite } = await import("../scripts/finalize-static-website.mjs");
  await assert.rejects(finalizeStaticWebsite(output, { docs: true }), /farmjs\.json as JSON \(HTTP 404/);
  // The route table is written only after every check passes.
  assert.equal(fs.readFileSync(path.join(output, "config.json"), "utf8"), before);
});
