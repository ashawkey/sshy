#!/usr/bin/env node
// Downloads Microsoft.Windows.Console.ConPTY (conpty.dll + OpenConsole.exe)
// into src-tauri/bin/ so portable-pty sideloads a modern ConPTY on Windows 10/11
// instead of falling back to the inbox conhost.exe.

import { createHash } from "node:crypto";
import { existsSync, mkdirSync, readFileSync, renameSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { inflateRawSync } from "node:zlib";

const VERSION = "1.25.261109001";
const URL = `https://api.nuget.org/v3-flatcontainer/microsoft.windows.console.conpty/${VERSION}/microsoft.windows.console.conpty.${VERSION}.nupkg`;

const FILES = {
  x64: [
    {
      entry: "runtimes/win-x64/native/conpty.dll",
      out: "conpty.dll",
      sha256: "e971856f89748dc3b458125e9afdd79b5e9574a7c937676116d3cbbd3b71f492",
    },
    {
      entry: "build/native/runtimes/x64/OpenConsole.exe",
      out: "OpenConsole.exe",
      sha256: "b17e48b07ef153b420f0a6e178bacd31fb4c3390e21ae746586213fc0719a775",
    },
  ],
  arm64: [
    {
      entry: "runtimes/win-arm64/native/conpty.dll",
      out: "conpty.dll",
      sha256: "3608cef830a1c4fbbf3981594ad3f64ebe2df6db98fe43a48a4ca7d2875d8959",
    },
    {
      entry: "build/native/runtimes/arm64/OpenConsole.exe",
      out: "OpenConsole.exe",
      sha256: "c04334f450b5731930b63a28ac4da8a058367242dbcf2fb9b323ea25e5a23252",
    },
  ],
};

function sha256(buf) {
  return createHash("sha256").update(buf).digest("hex");
}

/** Extract named entries from a ZIP buffer using its Central Directory. */
function extractZipEntries(buf, wantedNames) {
  // Locate End of Central Directory (signature 0x06054b50).
  let eocd = -1;
  const minOffset = Math.max(0, buf.length - 65557);
  for (let i = buf.length - 22; i >= minOffset; i--) {
    if (buf.readUInt32LE(i) === 0x06054b50) {
      eocd = i;
      break;
    }
  }
  if (eocd < 0) throw new Error("invalid zip: EOCD not found");

  const cdCount = buf.readUInt16LE(eocd + 10);
  let pos = buf.readUInt32LE(eocd + 16);
  const found = new Map();

  for (let i = 0; i < cdCount; i++) {
    if (buf.readUInt32LE(pos) !== 0x02014b50) {
      throw new Error("invalid zip: bad central directory header");
    }
    const method = buf.readUInt16LE(pos + 10);
    const compSize = buf.readUInt32LE(pos + 20);
    const nameLen = buf.readUInt16LE(pos + 28);
    const extraLen = buf.readUInt16LE(pos + 30);
    const commentLen = buf.readUInt16LE(pos + 32);
    const localOffset = buf.readUInt32LE(pos + 42);
    const name = buf.subarray(pos + 46, pos + 46 + nameLen).toString("utf8");
    pos += 46 + nameLen + extraLen + commentLen;

    if (!wantedNames.has(name)) continue;

    if (buf.readUInt32LE(localOffset) !== 0x04034b50) {
      throw new Error(`invalid zip: bad local header for ${name}`);
    }
    const localNameLen = buf.readUInt16LE(localOffset + 26);
    const localExtraLen = buf.readUInt16LE(localOffset + 28);
    const dataStart = localOffset + 30 + localNameLen + localExtraLen;
    const raw = buf.subarray(dataStart, dataStart + compSize);
    if (method === 0) {
      found.set(name, Buffer.from(raw));
    } else if (method === 8) {
      found.set(name, inflateRawSync(raw));
    } else {
      throw new Error(`unsupported zip compression method ${method} for ${name}`);
    }
  }
  return found;
}

async function main() {
  if (process.platform !== "win32" && !process.argv.includes("--force")) return;

  const archArg = process.argv.find((a) => a.startsWith("--arch="))?.slice(7);
  const arch = archArg || (process.arch === "arm64" ? "arm64" : "x64");
  const spec = FILES[arch];
  if (!spec) throw new Error(`unsupported Windows arch: ${arch}`);

  const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
  const outDir = join(root, "src-tauri", "bin");

  const upToDate = spec.every(({ out, sha256: expected }) => {
    const p = join(outDir, out);
    return existsSync(p) && sha256(readFileSync(p)) === expected;
  });
  if (upToDate) return;

  console.log(`[conpty] downloading Microsoft.Windows.Console.ConPTY ${VERSION} (${arch})…`);
  const res = await fetch(URL);
  if (!res.ok) throw new Error(`failed to download ConPTY package: HTTP ${res.status}`);
  const zipBuf = Buffer.from(await res.arrayBuffer());

  const wanted = new Set(spec.map((f) => f.entry));
  const entries = extractZipEntries(zipBuf, wanted);

  mkdirSync(outDir, { recursive: true });
  for (const { entry, out, sha256: expected } of spec) {
    const data = entries.get(entry);
    if (!data) throw new Error(`missing ${entry} in ConPTY package`);
    const actual = sha256(data);
    if (actual !== expected) {
      throw new Error(`sha256 mismatch for ${out}: expected ${expected}, got ${actual}`);
    }
    const dest = join(outDir, out);
    const tmp = `${dest}.tmp`;
    writeFileSync(tmp, data);
    renameSync(tmp, dest);
  }
  console.log(`[conpty] installed conpty.dll and OpenConsole.exe into src-tauri/bin/`);
}

main().catch((err) => {
  console.error(`[conpty] ${err instanceof Error ? err.message : err}`);
  process.exit(1);
});
