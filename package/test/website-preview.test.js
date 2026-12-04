const assert = require("node:assert/strict");
const fs = require("node:fs/promises");
const os = require("node:os");
const path = require("node:path");
const { test } = require("node:test");

test("static agent references take precedence over the docs runtime", async (t) => {
  const output = await fs.mkdtemp(path.join(os.tmpdir(), "riftri-agent-preview-test-"));
  t.after(() => fs.rm(output, { recursive: true, force: true }));
  await fs.mkdir(path.join(output, "static/docs"), { recursive: true });
  await fs.mkdir(path.join(output, "functions/__nitro.func"), { recursive: true });
  await fs.writeFile(path.join(output, "static/docs/installation.md"), "# Full installation reference");
  await fs.writeFile(path.join(output, "functions/__nitro.func/index.mjs"),
    'export default { fetch: () => new Response("docs runtime", { headers: { "Content-Type": "text/html" } }) };');
  await fs.writeFile(path.join(output, "config.json"), JSON.stringify({ version: 3, routes: [
    { src: "^/docs/.*\\.md$", headers: { "Content-Type": "text/plain; charset=utf-8", "Content-Disposition": "inline" }, continue: true },
    { handle: "filesystem" },
    { src: "^/docs(?:/.*)?$", dest: "/__nitro", headers: { "Cache-Control": "no-store" } },
  ] }));
  const { createStaticPreview } = await import("../../website/scripts/serve-static.mjs");
  const server = await createStaticPreview(output);
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  t.after(() => new Promise((resolve) => { server.close(resolve); server.closeAllConnections(); }));
  const base = `http://127.0.0.1:${server.address().port}`;
  for (const method of ["GET", "HEAD"]) {
    const response = await fetch(`${base}/docs/installation.md`, { method });
    assert.equal(response.status, 200);
    assert.equal(response.headers.get("content-disposition"), "inline");
    assert.match(response.headers.get("content-type"), /text\/plain/);
    assert.equal(await response.text(), method === "HEAD" ? "" : "# Full installation reference");
  }
  const rendered = await fetch(`${base}/docs/installation`);
  assert.equal(await rendered.text(), "docs runtime");
  assert.equal(rendered.headers.get("cache-control"), "no-store");
});

test("static preview serves every runtime route with only that route's headers", async (t) => {
  const output = await fs.mkdtemp(path.join(os.tmpdir(), "riftri-runtime-preview-test-"));
  t.after(() => fs.rm(output, { recursive: true, force: true }));
  await fs.mkdir(path.join(output, "static"), { recursive: true });
  await fs.mkdir(path.join(output, "functions/__nitro.func"), { recursive: true });
  // The runtime sets its own caching everywhere but under /docs.
  await fs.writeFile(path.join(output, "functions/__nitro.func/index.mjs"),
    'export default { fetch: (request) => { const { pathname } = new URL(request.url); return new Response(pathname, { headers: { "Content-Type": "application/json", ...(!pathname.startsWith("/docs") && { "Cache-Control": "public, max-age=0, must-revalidate" }) } }); } };');
  await fs.writeFile(path.join(output, "config.json"), JSON.stringify({ version: 3, routes: [
    { src: "^/\\.well-known/farmjs\\.json$", headers: { "Cache-Control": "no-store", "X-Robots-Tag": "noindex" }, continue: true },
    { handle: "filesystem" },
    { src: "^/docs(?:/.*)?$", dest: "/__nitro", headers: { "Cache-Control": "no-store" } },
    { src: "^/\\.well-known(?:/.*)?$", dest: "/__nitro" },
  ] }));
  const { createStaticPreview } = await import("../../website/scripts/serve-static.mjs");
  const server = await createStaticPreview(output);
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  t.after(() => new Promise((resolve) => { server.close(resolve); server.closeAllConnections(); }));
  const base = `http://127.0.0.1:${server.address().port}`;
  const docs = await fetch(`${base}/docs/installation`);
  assert.equal(await docs.text(), "/docs/installation");
  assert.equal(docs.headers.get("cache-control"), "no-store");
  const manifest = await fetch(`${base}/.well-known/farmjs.json`);
  assert.equal(manifest.status, 200);
  assert.equal(await manifest.text(), "/.well-known/farmjs.json");
  // As on Vercel, a header the function set wins over a route's; a route
  // fills in only the headers the function left out.
  assert.equal(manifest.headers.get("cache-control"), "public, max-age=0, must-revalidate");
  assert.equal(manifest.headers.get("x-robots-tag"), "noindex");
  assert.equal((await fetch(`${base}/.well-known/other`)).headers.get("x-robots-tag"), null);
  assert.equal((await fetch(`${base}/unrelated`)).status, 404);
});

test("static preview follows Farm's route table the way Vercel does", async (t) => {
  const output = await fs.mkdtemp(path.join(os.tmpdir(), "riftri-farm-routes-preview-test-"));
  t.after(() => fs.rm(output, { recursive: true, force: true }));
  await fs.mkdir(path.join(output, "static"), { recursive: true });
  await fs.mkdir(path.join(output, "functions/__nitro.func"), { recursive: true });
  await fs.writeFile(path.join(output, "static/index.html"), "home");
  await fs.writeFile(path.join(output, "static/index.md"), "# Riftri");
  await fs.writeFile(path.join(output, "static/404.html"), "branded error");
  await fs.writeFile(path.join(output, "functions/__nitro.func/index.mjs"), `export default { fetch: (request) => {
    const { pathname } = new URL(request.url);
    const markdown = (request.headers.get("accept") || "").includes("text/markdown");
    return new Response(\`runtime \${pathname}\${markdown ? " markdown" : ""}\`, { status: pathname.endsWith("/missing") ? 404 : 200, headers: { "Content-Type": markdown ? "text/markdown" : "text/html" } });
  } };`);
  const markdownAccept = [{ type: "header", key: "accept", value: ".*text/(?:markdown|plain).*" }];
  await fs.writeFile(path.join(output, "config.json"), JSON.stringify({ version: 3, routes: [
    { src: "^/index\\.md$", headers: { "Cache-Control": "public, max-age=300", "Content-Type": "text/plain; charset=utf-8" }, continue: true },
    { src: "^(?:/404|/)$", has: markdownAccept, dest: "/__nitro" },
    { headers: { "cache-control": "public, max-age=0, must-revalidate", Link: '</index.md>; rel="alternate"; type="text/markdown"' }, src: "/" },
    { handle: "filesystem" },
    { src: "^(?:/docs(?:/.*)?|/\\.well-known(?:/.*)?|/.*\\.md)$", dest: "/__nitro" },
    { src: "/.*", has: markdownAccept, dest: "/__nitro" },
    { src: "/.*", dest: "/404.html", status: 404 },
  ] }));
  const { createStaticPreview } = await import("../../website/scripts/serve-static.mjs");
  const server = await createStaticPreview(output);
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  t.after(() => new Promise((resolve) => { server.close(resolve); server.closeAllConnections(); }));
  const get = (route, options) => fetch(`http://127.0.0.1:${server.address().port}${route}`, options);
  const markdown = { headers: { Accept: "text/markdown" } };

  // A route's source matches the whole path: `/` labels the homepage only.
  const home = await get("/");
  assert.equal(await home.text(), "home");
  assert.equal(home.headers.get("cache-control"), "public, max-age=0, must-revalidate");
  assert.match(home.headers.get("link"), /index\.md/);
  const guide = await get("/index.md");
  assert.equal(await guide.text(), "# Riftri");
  assert.equal(guide.headers.get("cache-control"), "public, max-age=300");
  assert.equal(guide.headers.get("link"), null);
  // A request-header condition picks the runtime before the filesystem.
  assert.equal(await (await get("/", markdown)).text(), "runtime / markdown");
  // Runtime routes, matched without regard to case.
  assert.equal(await (await get("/.well-known/farmjs.json")).text(), "runtime /.well-known/farmjs.json");
  assert.equal(await (await get("/DOCS/cli")).text(), "runtime /DOCS/cli");
  const runtimeMissing = await get("/docs/missing");
  assert.equal(runtimeMissing.status, 404);
  assert.equal(await runtimeMissing.text(), "runtime /docs/missing");
  // Every other URL gets the static 404 page, or the runtime's Markdown 404.
  for (const method of ["GET", "HEAD"]) {
    const missing = await get("/missing", { method });
    assert.equal(missing.status, 404);
    assert.match(missing.headers.get("content-type"), /text\/html/);
    assert.equal(await missing.text(), method === "HEAD" ? "" : "branded error");
  }
  const missingMarkdown = await get("/missing", markdown);
  assert.equal(missingMarkdown.status, 404);
  assert.equal(await missingMarkdown.text(), "runtime /missing markdown");
});

test("static preview honors route overrides, branded errors, HEAD, and containment", async (t) => {
  const output = await fs.mkdtemp(path.join(os.tmpdir(), "riftri-preview-test-"));
  t.after(() => fs.rm(output, { recursive: true, force: true }));
  const root = path.join(output, "static");
  await fs.mkdir(path.join(root, "404"), { recursive: true });
  await fs.writeFile(path.join(root, "index.html"), "home");
  await fs.writeFile(path.join(root, "404/index.html"), "branded error");
  await fs.writeFile(path.join(root, "index.md"), "# Riftri");
  await fs.writeFile(path.join(output, "private.txt"), "not public");
  await fs.symlink(output, path.join(root, "escape"), process.platform === "win32" ? "junction" : "dir");
  await fs.writeFile(path.join(output, "config.json"), JSON.stringify({
    version: 3, overrides: { "index.html": { path: "" }, "404/index.html": { path: "404" } },
    routes: [
      { src: "^/index\\.md$", headers: { "Content-Type": "text/plain", "Content-Disposition": "inline" }, continue: true },
      { handle: "filesystem" }, { handle: "error" }, { src: "/.*", dest: "/404", status: 404 },
    ],
  }));
  const { createStaticPreview } = await import("../../website/scripts/serve-static.mjs");
  const server = await createStaticPreview(output);
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  t.after(() => new Promise((resolve) => { server.close(resolve); server.closeAllConnections(); }));
  const get = (route, options) => fetch(`http://127.0.0.1:${server.address().port}${route}`, options);
  for (const [route, status, body] of [["/", 200, "home"], ["/404", 200, "branded error"], ["/missing", 404, "branded error"]]) {
    const response = await get(route);
    assert.equal(response.status, status);
    assert.equal(await response.text(), body);
    assert.match(response.headers.get("content-type"), /text\/html/);
  }
  for (const [name, type] of [["robots.txt", "text/plain"], ["sitemap.xml", "application/xml"]]) {
    const content = await fs.readFile(path.join(__dirname, "../../website/public", name));
    await fs.writeFile(path.join(root, name), content);
    for (const method of ["GET", "HEAD"]) {
      const response = await get(`/${name}`, { method });
      assert.equal(response.status, 200);
      assert.equal(response.headers.get("content-type"), type);
      assert.equal(Number(response.headers.get("content-length")), content.length);
      assert.deepEqual(Buffer.from(await response.arrayBuffer()), method === "HEAD" ? Buffer.alloc(0) : content);
    }
  }
  const markdown = await get("/index.md");
  assert.equal(markdown.headers.get("content-disposition"), "inline");
  assert.equal(await markdown.text(), "# Riftri");
  const head = await get("/missing", { method: "HEAD" });
  assert.equal(head.status, 404);
  assert.equal(await head.text(), "");
  assert.equal(Number(head.headers.get("content-length")), "branded error".length);
  assert.equal((await get("/escape/private.txt")).status, 403);
  assert.equal((await get("/%zz")).status, 400);
  assert.equal((await get("/", { method: "POST" })).status, 405);
});
