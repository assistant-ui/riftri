"use strict";

const fs = require("node:fs");
const path = require("node:path");

// Kept in step with the ELF release gate and standalone installer by tests.
const GLIBC_FLOOR = "2.34";

const PLATFORM_PACKAGES = Object.freeze({
  "darwin-arm64": "riftri-darwin-arm64",
  "darwin-x64": "riftri-darwin-x64",
  "linux-arm64-gnu": "riftri-linux-arm64-gnu",
  "linux-arm64-musl": "riftri-linux-arm64-musl",
  "linux-x64-gnu": "riftri-linux-x64-gnu",
  "linux-x64-musl": "riftri-linux-x64-musl",
  "win32-arm64": "riftri-win32-arm64",
  "win32-x64": "riftri-win32-x64",
});

// The process's own glibc runtime version (or its absence) never changes, so
// the real report is read once per module. Injected reports are not cached.
let processGlibcRuntime = null;

function glibcVersionRuntime(report) {
  const cacheable = report === process.report;
  if (cacheable && processGlibcRuntime) return processGlibcRuntime.version;

  // Only libuv's endpoint hosts and header.networkInterfaces depend on this
  // setting. With it, getReport() skips the synchronous reverse DNS lookup
  // of each socket on this thread on Node 20.18.3, 22.12.0 and later;
  // earlier releases that have the setting ignore it in getReport(). Node 18
  // has no such setting, so it is left untouched there.
  const excludeNetwork = report.excludeNetwork;
  const toggle = typeof excludeNetwork === "boolean";
  let version;
  try {
    if (toggle) report.excludeNetwork = true;
    version = report.getReport()?.header?.glibcVersionRuntime;
  } finally {
    if (toggle) report.excludeNetwork = excludeNetwork;
  }
  if (cacheable) processGlibcRuntime = { version };
  return version;
}

function detectLinuxLibc(report = process.report) {
  if (!report || typeof report.getReport !== "function") {
    return "unknown";
  }

  const version = glibcVersionRuntime(report);
  if (!version) return "musl";
  const parts = typeof version === "string" && /^(\d+)\.(\d+)(?:\.\d+)?$/.exec(version);
  const [major, minor] = parts ? parts.slice(1, 3).map(Number) : [];
  const [floorMajor, floorMinor] = GLIBC_FLOOR.split(".").map(Number);
  if (!Number.isSafeInteger(major) || !Number.isSafeInteger(minor) ||
      major < floorMajor || (major === floorMajor && minor < floorMinor)) {
    // npm excludes musl optional dependencies on glibc hosts. Do not select
    // an absent package or attempt to execute an incompatible GNU binary.
    throw new Error(
      `Riftri's GNU npm binary requires glibc ${GLIBC_FLOOR} or newer (detected ${version}); ` +
      "use the standalone installer at https://riftri.dev/install.sh for the static musl binary, " +
      "then set RIFTRI_BINARY to its absolute path when using the Node SDK",
    );
  }
  return "gnu";
}

function platformKey(
  platform = process.platform,
  architecture = process.arch,
  report = process.report,
) {
  if (platform === "linux") {
    return `${platform}-${architecture}-${detectLinuxLibc(report)}`;
  }
  return `${platform}-${architecture}`;
}

function packageNameForPlatform(platform, architecture, report) {
  return PLATFORM_PACKAGES[platformKey(platform, architecture, report)] ?? null;
}

function binaryName(platform = process.platform) {
  return platform === "win32" ? "riftri.exe" : "riftri";
}

function assertUsableBinary(candidate, source) {
  try {
    // Follow executable symlinks, but reject directories and special files
    // that can pass an access check without being runnable binaries.
    if (!fs.statSync(candidate).isFile()) throw new Error("not a regular file");
    fs.accessSync(
      candidate,
      process.platform === "win32" ? fs.constants.F_OK : fs.constants.X_OK,
    );
  } catch {
    throw new Error(`${source} does not contain an executable Riftri binary: ${candidate}`);
  }
  return candidate;
}

function unpackedElectronBinary(candidate) {
  if (!process.versions.electron) return candidate;
  const segments = candidate.split(path.sep);
  const archive = segments.findLastIndex((segment) => segment.endsWith(".asar"));
  if (archive < 0) return candidate;
  // Electron can read an archived executable, but the OS cannot spawn it.
  // Validate the physical file below instead of relying on Electron's virtual fs.
  segments[archive] += ".unpacked";
  return segments.join(path.sep);
}

function launcherVersion() {
  for (const candidate of [
    path.join(__dirname, "..", "package.json"),
    path.join(__dirname, "..", "..", "package.json"),
  ]) {
    try {
      const manifest = JSON.parse(fs.readFileSync(candidate, "utf8"));
      if (manifest.name === "riftri" && typeof manifest.version === "string") {
        return manifest.version;
      }
    } catch {
      // The source and staged package layouts put the root manifest at different depths.
    }
  }
  throw new Error("could not read the riftri launcher version");
}

function assertCompatiblePackageManifest(manifest, packageName, expectedVersion) {
  if (manifest.name !== packageName || manifest.version !== expectedVersion) {
    throw new Error(
      `the optional native package ${packageName} does not match riftri ${expectedVersion}; reinstall riftri and its optional dependencies together`,
    );
  }
}

function resolveBinary(options = {}) {
  const environment = options.environment ?? process.env;
  const platform = options.platform ?? process.platform;
  const architecture = options.architecture ?? process.arch;
  const report = options.report ?? process.report;

  if (environment.RIFTRI_BINARY) {
    const override = path.resolve(environment.RIFTRI_BINARY);
    return assertUsableBinary(override, "RIFTRI_BINARY");
  }

  const packageName = packageNameForPlatform(platform, architecture, report);
  if (!packageName) {
    const key = platformKey(platform, architecture, report);
    throw new Error(
      `no prebuilt native package is available for ${key}; supported packages: ${Object.keys(PLATFORM_PACKAGES).join(", ")}`,
    );
  }

  let packageJson;
  try {
    packageJson = require.resolve(`${packageName}/package.json`);
  } catch {
    throw new Error(
      `the optional native package ${packageName} is missing; reinstall without --omit=optional, or build Riftri from source`,
    );
  }

  let packageManifest;
  try {
    packageManifest = JSON.parse(fs.readFileSync(packageJson, "utf8"));
  } catch {
    throw new Error(`the optional native package ${packageName} has an invalid manifest`);
  }
  assertCompatiblePackageManifest(
    packageManifest,
    packageName,
    options.expectedVersion ?? launcherVersion(),
  );

  const candidate = path.join(path.dirname(packageJson), "bin", binaryName(platform));
  return assertUsableBinary(unpackedElectronBinary(candidate), packageName);
}

module.exports = {
  GLIBC_FLOOR,
  PLATFORM_PACKAGES,
  assertCompatiblePackageManifest,
  binaryName,
  detectLinuxLibc,
  packageNameForPlatform,
  platformKey,
  resolveBinary,
};
