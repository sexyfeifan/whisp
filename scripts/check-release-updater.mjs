import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { checkUpdaterSigning, publishUpdater } from "./release-updater.mjs";

// Run with node --test scripts/check-release-updater.mjs (requires minisign).
const tauriCli = fileURLToPath(new URL("../node_modules/@tauri-apps/cli/tauri.js", import.meta.url));

test("the CI signer normalizes private-key formatting and keeps the password exact", () => {
  const root = mkdtempSync(join(tmpdir(), "whisp-updater-key-test-"));
  try {
    const path = join(root, "test.key");
    const password = " fixture password ";
    execFileSync(process.execPath, [tauriCli, "signer", "generate", "--ci", "--write-keys", path, "--password", password], {
      stdio: "ignore",
    });
    const publicKey = readFileSync(`${path}.pub`, "utf8");
    const inline = readFileSync(path, "utf8").trim();
    const raw = Buffer.from(inline, "base64").toString("utf8").replace(/\n/g, "\r\n");
    const base = { PATH: process.env.PATH, TAURI_SIGNING_PRIVATE_KEY_PASSWORD: password };
    for (const TAURI_SIGNING_PRIVATE_KEY of [` \n${inline}\r\n `, raw]) {
      assert.doesNotThrow(() => checkUpdaterSigning({ publicKey, env: { ...base, TAURI_SIGNING_PRIVATE_KEY } }));
    }
    assert.doesNotThrow(
      () => checkUpdaterSigning({
        publicKey,
        env: { ...base, TAURI_SIGNING_PRIVATE_KEY: inline, TAURI_SIGNING_PRIVATE_KEY_PASSWORD: `${password}\r\n` },
      }),
    );
    assert.throws(
      () => checkUpdaterSigning({
        publicKey,
        env: { ...base, TAURI_SIGNING_PRIVATE_KEY: inline, TAURI_SIGNING_PRIVATE_KEY_PASSWORD: password.trim() },
      }),
      /could not be decrypted/,
    );
    assert.throws(
      () => checkUpdaterSigning({ publicKey, env: { ...base, TAURI_SIGNING_PRIVATE_KEY: "/missing/key.file" } }),
      /Invalid updater private key format/,
    );

    const passwordlessKey = join(root, "passwordless.key");
    execFileSync(process.execPath, [tauriCli, "signer", "generate", "--ci", "--write-keys", passwordlessKey], {
      stdio: "ignore",
    });
    assert.doesNotThrow(() => checkUpdaterSigning({
      publicKey: readFileSync(`${passwordlessKey}.pub`, "utf8"),
      env: { ...base, TAURI_SIGNING_PRIVATE_KEY: readFileSync(passwordlessKey, "utf8") },
    }));
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("the native updater feed verifies every artifact and rejects a wrong key", () => {
  const root = mkdtempSync(join(tmpdir(), "whisp-updater-test-"));
  try {
    const key = join(root, "updater.key");
    const wrongKey = join(root, "wrong.key");
    for (const path of [key, wrongKey]) {
      execFileSync(process.execPath, [tauriCli, "signer", "generate", "--ci", "--write-keys", path], { stdio: "ignore" });
    }

    const artifactsDir = join(root, "artifacts");
    const releaseDir = join(root, "release");
    mkdirSync(releaseDir);
    const files = {
      "darwin-aarch64": "Whisp_0.0.1_aarch64.app.tar.gz",
      "darwin-x86_64": "Whisp_0.0.1_x64.app.tar.gz",
      "linux-x86_64": "Whisp_0.0.1_amd64.AppImage",
      "linux-x86_64-deb": "Whisp_0.0.1_amd64.deb",
      "linux-x86_64-rpm": "Whisp-0.0.1-1.x86_64.rpm",
      "windows-x86_64": "Whisp_0.0.1_x64-setup.exe",
      "windows-x86_64-msi": "Whisp_0.0.1_x64_en-US.msi",
    };
    for (const [target, name] of Object.entries(files)) {
      const folder = target.startsWith("darwin-")
        ? join(artifactsDir, target.endsWith("aarch64") ? "release-mac-arm64" : "release-mac-x64", "macos")
        : releaseDir;
      mkdirSync(folder, { recursive: true });
      writeFileSync(join(folder, name), `fixture for ${target}`);
    }

    const options = {
      artifactsDir,
      releaseDir,
      repository: "example/Whisp",
      tag: "v0.0.1",
      publicKey: readFileSync(`${key}.pub`, "utf8"),
      manifestName: "latest-v4.json",
      env: { PATH: process.env.PATH, TAURI_SIGNING_PRIVATE_KEY_PATH: wrongKey },
    };
    const manifestPath = join(releaseDir, options.manifestName);
    const manualFiles = readdirSync(releaseDir);
    assert.throws(() => publishUpdater({ ...options, manifestName: undefined }), /versioned latest-vN.json/);
    assert.throws(() => publishUpdater({ ...options, manifestName: "../latest-v4.json" }), /versioned latest-vN.json/);
    assert.throws(() => publishUpdater(options), /did not verify against the configured public key/);
    assert.throws(
      () => publishUpdater({ ...options, publicKey: Buffer.from(options.publicKey, "base64").toString().trim().split("\n")[1] }),
      /base64-encoded minisign public key file/,
    );
    assert.deepEqual(readdirSync(releaseDir), manualFiles);

    const manifest = publishUpdater({ ...options, env: { ...options.env, TAURI_SIGNING_PRIVATE_KEY_PATH: key } });
    assert.deepEqual(JSON.parse(readFileSync(manifestPath, "utf8")), manifest);
    assert.deepEqual(Object.keys(manifest.platforms), Object.keys(files));
    assert.equal(manifest.version, "0.0.1");
    assert.equal(existsSync(join(releaseDir, "latest.json")), false);
    assert.equal(existsSync(join(releaseDir, "latest-v2.json")), false);
    assert.equal(existsSync(join(releaseDir, "latest-v3.json")), false);
    for (const [target, name] of Object.entries(files)) {
      assert.equal(manifest.platforms[target].url, `https://github.com/example/Whisp/releases/download/v0.0.1/${name}`);
      assert.equal(manifest.platforms[target].signature, readFileSync(join(releaseDir, `${name}.sig`), "utf8"));
      assert.equal(readFileSync(join(releaseDir, name), "utf8"), `fixture for ${target}`);
    }
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});
