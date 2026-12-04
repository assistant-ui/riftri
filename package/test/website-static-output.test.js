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

// A complete docs build output whose runtime is `runtimeSource`.
async function docsOutput(t, runtimeSource) {
  const output = fs.mkdtempSync(path.join(os.tmpdir(), "riftri-docs-runtime-output-"));
  t.after(() => fs.rmSync(output, { recursive: true, force: true }));
  fs.mkdirSync(path.join(output, "static/404"), { recursive: true });
  for (const name of ["index.html", "index.md", "install.sh", "install.ps1", "robots.txt", "sitemap.xml", "404/index.html"]) {
    fs.writeFileSync(path.join(output, "static", name), name);
  }
  fs.writeFileSync(path.join(output, "config.json"), JSON.stringify({ version: 3, routes: [
    { src: "^/assets/(.*)$", headers: { "Cache-Control": "public, max-age=31536000, immutable" }, continue: true },
  ] }));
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
  for (const name of ["index.html", "index.md", "install.sh", "install.ps1", "robots.txt", "sitemap.xml"]) {
    fs.writeFileSync(path.join(output, "static", name), name === "index.md" ? markdown : name);
  }
  fs.mkdirSync(path.join(output, "static", "404"));
  fs.writeFileSync(path.join(output, "static", "404", "index.html"), "404");
  fs.writeFileSync(path.join(output, "nitro.json"), "{}");
  fs.writeFileSync(
    path.join(output, "config.json"),
    JSON.stringify({
      version: 3,
      routes: [
        {
          src: "^/assets/.+$",
          headers: { "Cache-Control": "public, max-age=31536000, immutable" },
          continue: true,
        },
        { handle: "filesystem" },
        { src: "/(.*)", dest: "/__nitro" },
      ],
    }),
  );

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
  assert.ok(config.routes.every((route) => route.dest !== "/__nitro"));

  // The error phase must come after the filesystem handle, or every request
  // would fall through to the 404 page.
  const filesystemIndex = config.routes.findIndex((route) => route.handle === "filesystem");
  const errorIndex = config.routes.findIndex((route) => route.handle === "error");
  assert.ok(errorIndex > filesystemIndex);
  assert.deepEqual(config.routes.at(-1), { src: "/.*", status: 404, dest: "/404" });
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
  // The rebuilt route table keeps exactly one route from the build output,
  // found by searching for the literal "immutable". If the framework changed
  // how it emits that header, the route would vanish from production with no
  // error anywhere: finalization succeeds, and verify-website.mjs checks no
  // asset's Cache-Control. riftri.dev serves hashed assets immutable today.
  const output = fs.mkdtempSync(path.join(os.tmpdir(), "riftri-cache-output-"));
  t.after(() => fs.rmSync(output, { recursive: true, force: true }));
  fs.mkdirSync(path.join(output, "static/404"), { recursive: true });
  for (const name of ["index.html", "index.md", "install.sh", "install.ps1", "robots.txt", "sitemap.xml", "404/index.html"]) {
    fs.writeFileSync(path.join(output, "static", name), name);
  }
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

test("docs finalization retains only the narrow docs runtime routes", async (t) => {
  const output = fs.mkdtempSync(path.join(os.tmpdir(), "riftri-docs-output-"));
  t.after(() => fs.rmSync(output, { recursive: true, force: true }));
  fs.mkdirSync(path.join(output, "static/404"), { recursive: true });
  for (const name of ["index.html", "index.md", "install.sh", "install.ps1", "robots.txt", "sitemap.xml", "404/index.html"]) {
    fs.writeFileSync(path.join(output, "static", name), name);
  }
  // A real build always emits this route; finalization now refuses without it.
  fs.writeFileSync(
    path.join(output, "config.json"),
    JSON.stringify({
      version: 3,
      routes: [
        {
          src: "^/assets/(.*)$",
          headers: { "Cache-Control": "public, max-age=31536000, immutable" },
          continue: true,
        },
      ],
    }),
  );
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
  const route = config.routes.find((entry) => entry.dest === "/__nitro" && new RegExp(entry.src).test("/docs"));
  const pattern = new RegExp(route.src);
  for (const url of ["/docs", "/docs.md", "/docs/cli", "/docs/cli.md", "/api/docs"]) assert.ok(pattern.test(url), url);
  for (const url of ["/", "/index.md", "/install.sh", "/api/unknown", "/api/docs/mcp", "/docs-unrelated"]) assert.ok(!pattern.test(url), url);
  assert.equal(route.headers["Cache-Control"], "no-store");
  assert.match(route.headers.Vary, /x-farm-docs-navigation/);
  assert.ok(config.routes.indexOf(route) > config.routes.findIndex((entry) => entry.handle === "filesystem"));
  assert.ok(config.routes.indexOf(route) < config.routes.findIndex((entry) => entry.handle === "error"));
  // Every docs page links the adapter's stylesheet, which the narrow runtime
  // route above never reaches, so it ships as a static file instead.
  assert.ok(!pattern.test("/__farm_docs/browser.css"));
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
  const output = fs.mkdtempSync(path.join(os.tmpdir(), "riftri-docs-css-output-"));
  t.after(() => fs.rmSync(output, { recursive: true, force: true }));
  fs.mkdirSync(path.join(output, "static/404"), { recursive: true });
  for (const name of ["index.html", "index.md", "install.sh", "install.ps1", "robots.txt", "sitemap.xml", "404/index.html"]) {
    fs.writeFileSync(path.join(output, "static", name), name);
  }
  fs.writeFileSync(path.join(output, "config.json"), JSON.stringify({ version: 3, routes: [
    { src: "^/assets/(.*)$", headers: { "Cache-Control": "public, max-age=31536000, immutable" }, continue: true },
  ] }));
  const runtime = path.join(output, "functions/__nitro.func");
  fs.mkdirSync(path.join(runtime, "farm-docs-content"), { recursive: true });
  fs.writeFileSync(path.join(runtime, "index.mjs"), 'export default { fetch: () => new Response("missing", { status: 404 }) };');
  fs.writeFileSync(path.join(runtime, "farm-docs-content/page.md"), "# Docs");
  const { pages } = await import("../scripts/stage-website-docs.mjs");
  for (const page of pages) {
    const reference = page.slug ? path.join(output, "static/docs", `${page.slug}.md`) : path.join(output, "static/docs.md");
    fs.mkdirSync(path.dirname(reference), { recursive: true });
    fs.writeFileSync(reference, "# Full reference");
  }
  const { finalizeStaticWebsite } = await import("../scripts/finalize-static-website.mjs");
  await assert.rejects(finalizeStaticWebsite(output, { docs: true }), /browser\.css as CSS \(HTTP 404/);
  assert.ok(!fs.existsSync(path.join(output, "static/__farm_docs")));
});

test("docs finalization keeps Farm's well-known endpoints on the runtime", async (t) => {
  // Farm.js Infra and other tools discover the app from these, and only the
  // runtime answers them. Like Farm's own static-404 routes, the whole prefix
  // stays on the runtime.
  const output = await docsOutput(t, docsRuntime);
  const { finalizeStaticWebsite } = await import("../scripts/finalize-static-website.mjs");
  await finalizeStaticWebsite(output, { docs: true });
  const config = JSON.parse(fs.readFileSync(path.join(output, "config.json")));
  const route = config.routes.find((entry) => entry.dest === "/__nitro" && new RegExp(entry.src).test("/.well-known/farmjs.json"));
  assert.ok(route, "expected a runtime route for /.well-known/farmjs.json");
  // Farm 0.1.34's manifest path, and the endpoints an app turns on.
  for (const url of ["/.well-known/farmjs", "/.well-known/ai-catalog.json", "/.well-known/api-catalog", "/.well-known/agent.json", "/.well-known/llms.txt", "/.well-known"]) {
    assert.ok(new RegExp(route.src).test(url), url);
  }
  for (const url of ["/.well-knownx", "/app/.well-known/farmjs.json", "/install.sh", "/"]) {
    assert.ok(!config.routes.some((entry) => entry.dest === "/__nitro" && new RegExp(entry.src).test(url)), url);
  }
  // The runtime's own caching, ETag, and CORS headers reach the client.
  assert.equal(route.headers, undefined);
  assert.ok(config.routes.indexOf(route) > config.routes.findIndex((entry) => entry.handle === "filesystem"));
  assert.ok(config.routes.indexOf(route) < config.routes.findIndex((entry) => entry.handle === "error"));
});

test("docs finalization fails closed when the runtime does not serve Farm's app manifest", async (t) => {
  const output = await docsOutput(t, `export default { fetch: (request) => new URL(request.url).pathname === "/__farm_docs/browser.css"
    ? new Response("@layer farm-docs-adapter{}", { headers: { "Content-Type": "text/css; charset=utf-8" } })
    : new Response("missing", { status: 404 }) };`);
  const { finalizeStaticWebsite } = await import("../scripts/finalize-static-website.mjs");
  await assert.rejects(finalizeStaticWebsite(output, { docs: true }), /farmjs\.json as JSON \(HTTP 404/);
  // The route table is rebuilt only after every check passes.
  assert.ok(!JSON.parse(fs.readFileSync(path.join(output, "config.json"))).routes.some((entry) => entry.dest === "/__nitro"));
});
