import { createServer } from "node:http";
import { readFile, realpath } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

// Preview the actual finalized build, including its public file response headers.
const types = { ".html": "text/html", ".js": "text/javascript", ".css": "text/css", ".svg": "image/svg+xml", ".png": "image/png", ".woff2": "font/woff2", ".json": "application/json", ".md": "text/plain", ".sh": "text/plain", ".ps1": "text/plain", ".txt": "text/plain", ".xml": "application/xml" };

export async function createStaticPreview(output = fileURLToPath(new URL("../.vercel/output/", import.meta.url))) {
  const root = await realpath(path.join(output, "static"));
  const config = JSON.parse(await readFile(path.join(output, "config.json"), "utf8"));
  if (config.version !== 3) throw new Error("Expected Build Output API version 3");
  const aliases = new Map(Object.entries(config.overrides || {})
    .filter(([, value]) => typeof value.path === "string")
    .map(([file, value]) => [`/${value.path}`, file]));
  const routes = config.routes || [];
  // Vercel's phases: the routes before the filesystem, the filesystem, then
  // the routes after it (Farm's runtime routes and its static 404).
  const filesystemIndex = routes.findIndex((route) => route.handle === "filesystem");
  const beforeFilesystem = filesystemIndex < 0 ? routes : routes.slice(0, filesystemIndex);
  const afterFilesystem = filesystemIndex < 0 ? [] : routes.slice(filesystemIndex + 1);
  const runtime = routes.some((route) => route.dest === "/__nitro")
    ? (await import(pathToFileURL(path.join(output, "functions/__nitro.func/index.mjs")).href)).default
    : undefined;

  // Vercel matches a route against the whole path, without regard to case
  // unless the route says so, and checks its request-header conditions.
  function matches(route, pathname, request) {
    if (typeof route.src !== "string") return false;
    if (!new RegExp(`^(?:${route.src})$`, route.caseSensitive ? "" : "i").test(pathname)) return false;
    return (route.has || []).every((condition) => {
      const value = condition.type === "header" ? request.headers[condition.key.toLowerCase()] : undefined;
      return value !== undefined && (condition.value === undefined || new RegExp(`^(?:${condition.value})$`).test(value));
    });
  }
  const destination = (list, pathname, request) => list.find((route) => route.dest && !route.continue && matches(route, pathname, request));
  // Farm writes some header names in lower case and this site in title case.
  function routeHeaders(pathname, request) {
    const headers = {};
    for (const route of beforeFilesystem) {
      if (!route.headers || !matches(route, pathname, request)) continue;
      for (const [name, value] of Object.entries(route.headers)) headers[name.toLowerCase()] = value;
    }
    return headers;
  }

  async function resolveFile(pathname) {
    const file = await realpath(path.join(root, aliases.get(pathname) ?? (pathname === "/" ? "index.html" : pathname)));
    const relative = path.relative(root, file);
    if (relative === ".." || relative.startsWith(`..${path.sep}`) || path.isAbsolute(relative)) {
      throw Object.assign(new Error("Outside static root"), { code: "FORBIDDEN" });
    }
    return { file, bytes: await readFile(file) };
  }

  return createServer(async (request, response) => {
    if (!["GET", "HEAD"].includes(request.method)) {
      response.writeHead(405, { Allow: "GET, HEAD" }).end();
      return;
    }
    try {
      const pathname = decodeURIComponent(new URL(request.url, "http://localhost").pathname);
      let result;
      let status = 200;
      let route = destination(beforeFilesystem, pathname, request);
      if (!route) {
        try {
          result = await resolveFile(pathname);
        } catch (error) {
          if (!["ENOENT", "ENOTDIR", "EISDIR"].includes(error.code)) throw error;
          // Match Vercel's filesystem-first routing: agent.md companions are
          // static assets, while the public guides, search, and Farm's
          // well-known endpoints use the runtime, and every other URL gets the
          // static 404 page.
          route = destination(afterFilesystem, pathname, request);
          if (!route) throw error;
        }
      }
      if (route?.dest === "/__nitro" && runtime) {
        const rendered = await runtime.fetch(new Request(new URL(request.url, `http://${request.headers.host}`), { method: request.method, headers: request.headers }));
        // Like Vercel, a route's headers fill in what the function did not set.
        const headers = new Headers(rendered.headers);
        const added = rendered.ok ? { ...routeHeaders(pathname, request), ...route.headers } : { ...route.headers };
        for (const [name, value] of Object.entries(added)) if (!headers.has(name)) headers.set(name, value);
        response.writeHead(rendered.status, Object.fromEntries(headers));
        response.end(request.method === "HEAD" ? undefined : Buffer.from(await rendered.arrayBuffer()));
        return;
      }
      if (route) {
        result = await resolveFile(route.dest);
        status = route.status ?? 200;
      }
      const headers = { "content-type": types[path.extname(result.file)] || "application/octet-stream", ...routeHeaders(pathname, request) };
      // A missing installer/Markdown URL must not relabel the error page as text.
      if (status === 404) headers["content-type"] = "text/html; charset=utf-8";
      response.writeHead(status, { ...headers, "content-length": result.bytes.length });
      response.end(request.method === "HEAD" ? undefined : result.bytes);
    } catch (error) {
      const status = error.code === "FORBIDDEN" ? 403 : error instanceof URIError ? 400 : ["ENOENT", "ENOTDIR", "EISDIR"].includes(error.code) ? 404 : 500;
      response.writeHead(status, { "Content-Type": "text/plain" }).end(request.method === "HEAD" ? undefined : status === 404 ? "Not found" : "Request failed");
    }
  });
}

if (process.argv[1] && import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href) {
  const port = Number(process.env.RIFTRI_PREVIEW_PORT || 4318);
  const server = await createStaticPreview();
  server.listen(port, "127.0.0.1", () => console.log(`Riftri preview: http://127.0.0.1:${server.address().port}`));
}
