import { defineConfig } from "@farm.js/core";
import { withDocs } from "@farming-labs/farmjs/config";

let scopedDocsGlob = false;

export default withDocs(defineConfig({
  vite: {
    plugins: [{
      name: "riftri-public-docs-only",
      enforce: "pre",
      buildStart() {
        scopedDocsGlob = false;
      },
      transform(code: string, id: string) {
        if (id !== "\0virtual:farming-labs-farmjs/page-loaders") return null;
        // Adapter 0.2.163 still globs every Markdown file in the project, one
        // lazy chunk per file, and has no option to scope it. Only staged public
        // guides belong in the UI; the full-reference `.md` companions under
        // public/docs stay raw assets, not adapter pages.
        const broadGlob = 'import.meta.glob("/**/*.{md,mdx}")';
        if (!code.includes(broadGlob)) throw new Error("Review the docs adapter Markdown glob before upgrading it.");
        scopedDocsGlob = true;
        return { code: code.replace(broadGlob, 'import.meta.glob("/src/app/docs/**/*.{md,mdx}")'), map: null };
      },
      buildEnd(error?: Error) {
        // A build that never loads the page loaders means the adapter moved its
        // glob again, and the broad one would ship unscoped.
        if (!error && !this.meta.watchMode && !scopedDocsGlob) {
          throw new Error("Review the docs adapter Markdown glob before upgrading it.");
        }
      },
    }],
    // Dev pre-bundling would serve the adapter from .vite/deps, where the
    // transform above never sees its real path, so development would import
    // every Markdown file in the project.
    optimizeDeps: { exclude: ["@farming-labs/farmjs"] },
  },
  theme: {
    default: "dark",
  },
  images: {
    provider: "none",
  },
  // The branded page answers every URL nothing else does, as Farm's built
  // 404.html on the CDN and from the server; `/404` still renders it too.
  notFound: {
    component: "src/app/404/page.tsx",
  },
  deploy: {
    target: "vercel",
  },
  experimental: {
    // Farm lists every path its server answers (docs, `/api/docs`, the
    // `/.well-known` endpoints, `/mcp`, `llms.txt`) and gives every other URL
    // the built 404 page from the CDN instead of a function run.
    staticNotFound: true,
  },
}), {
  // Wraps every docs page; it also hosts the "Copy .md" clipboard listener.
  shell: "src/components/docs-shell.tsx",
});
