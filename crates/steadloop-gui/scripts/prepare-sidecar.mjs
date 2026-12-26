import { execSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const guiDir = path.resolve(__dirname, "..");
const repoRoot = path.resolve(guiDir, "..", "..");

function detectTargetTriple() {
  if (process.env.TAURI_ENV_TARGET_TRIPLE) {
    return process.env.TAURI_ENV_TARGET_TRIPLE;
  }
  const rustcV = execSync("rustc -vV", { encoding: "utf8" });
  const match = rustcV.match(/^host:\s*(.+)$/m);
  if (!match) {
    throw new Error("Could not determine Rust host target triple from `rustc -vV`");
  }
  return match[1].trim();
}

const targetTriple = detectTargetTriple();
const isWindows = targetTriple.includes("windows");
const ext = isWindows ? ".exe" : "";

const cargoArgs = ["build", "--release", "--locked", "--bin", "steadloop"];
if (process.env.TAURI_ENV_TARGET_TRIPLE) {
  cargoArgs.push("--target", targetTriple);
}

console.log(`Building steadloop sidecar for ${targetTriple}...`);
execSync(`cargo ${cargoArgs.join(" ")}`, {
  cwd: repoRoot,
  stdio: "inherit",
});

const builtBin = process.env.TAURI_ENV_TARGET_TRIPLE
  ? path.join(repoRoot, "target", targetTriple, "release", `steadloop${ext}`)
  : path.join(repoRoot, "target", "release", `steadloop${ext}`);

const binariesDir = path.join(guiDir, "src-tauri", "binaries");
fs.mkdirSync(binariesDir, { recursive: true });
const destBin = path.join(binariesDir, `steadloop-${targetTriple}${ext}`);

fs.copyFileSync(builtBin, destBin);
if (!isWindows) {
  fs.chmodSync(destBin, 0o755);
}

console.log(`Prepared sidecar at ${destBin}`);
