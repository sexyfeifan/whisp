import { spawnSync } from "node:child_process";
import { copyFileSync, mkdtempSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const tauriCli = fileURLToPath(new URL("../node_modules/@tauri-apps/cli/tauri.js", import.meta.url));
const upstream = "https://github.com";

function decodePublicKey(publicKey) {
  const decoded = Buffer.from(publicKey, "base64");
  const [comment, key] = decoded.toString("utf8").trimEnd().split("\n");
  const keyBytes = Buffer.from(key || "", "base64");
  if (
    decoded.toString("base64") !== publicKey ||
    !comment.startsWith("untrusted comment: ") ||
    keyBytes.length !== 42 ||
    keyBytes.subarray(0, 2).toString() !== "Ed" ||
    keyBytes.toString("base64") !== key
  ) {
    throw new Error("The Tauri updater public key must be the base64-encoded minisign public key file.");
  }
  return decoded;
}

function expectedAssets(version) {
  return [
    { target: "darwin-aarch64", name: `Whisp_${version}_aarch64.app.tar.gz`, artifact: "release-mac-arm64" },
    { target: "darwin-x86_64", name: `Whisp_${version}_x64.app.tar.gz`, artifact: "release-mac-x64" },
    { target: "linux-x86_64", name: `Whisp_${version}_amd64.AppImage` },
    { target: "linux-x86_64-deb", name: `Whisp_${version}_amd64.deb` },
    { target: "linux-x86_64-rpm", name: `Whisp-${version}-1.x86_64.rpm` },
    { target: "windows-x86_64", name: `Whisp_${version}_x64-setup.exe` },
    { target: "windows-x86_64-msi", name: `Whisp_${version}_x64_en-US.msi` },
  ];
}

function signingEnvironment(env) {
  const {
    TAURI_SIGNING_PRIVATE_KEY: privateKey,
    TAURI_SIGNING_PRIVATE_KEY_PATH: privateKeyPath,
    TAURI_SIGNING_PRIVATE_KEY_PASSWORD: password,
    ...verifyEnv
  } = env;
  for (const legacy of ["TAURI_PRIVATE_KEY", "TAURI_PRIVATE_KEY_PATH", "TAURI_PRIVATE_KEY_PASSWORD"]) {
    delete verifyEnv[legacy];
  }
  if (!privateKey && !privateKeyPath) {
    throw new Error("The TAURI_SIGNING_PRIVATE_KEY secret is missing.");
  }
  let key;
  try {
    key = (privateKey || readFileSync(privateKeyPath, "utf8")).trim();
  } catch {
    throw new Error("The configured updater private key file could not be read.");
  }
  if (!key.startsWith("untrusted comment:")) {
    const encoded = key.replace(/\s/g, "");
    const decoded = Buffer.from(encoded, "base64");
    key = decoded.toString("base64") === encoded ? decoded.toString("utf8") : "";
  }
  const [comment, encodedSecret, ...rest] = key.trim().split(/\r?\n/);
  const blob = encodedSecret?.trim() ?? "";
  if (!comment.startsWith("untrusted comment: ") || !blob || rest.length
      || Buffer.from(blob, "base64").toString("base64") !== blob) {
    throw new Error("Invalid updater private key format. Use the contents of the Tauri private key file.");
  }
  return {
    verifyEnv,
    signEnv: {
      ...verifyEnv,
      TAURI_SIGNING_PRIVATE_KEY: Buffer.from(`${comment}\n${blob}\n`).toString("base64"),
      TAURI_SIGNING_PRIVATE_KEY_PASSWORD: password ?? "",
    },
  };
}

function signAndVerify(staged, name, publicKeyPath, { signEnv, verifyEnv }) {
  const sign = (env) => spawnSync(process.execPath, [tauriCli, "signer", "sign", staged], {
    env,
    encoding: "utf8",
  });
  const wrongPassword = ({ stdout, stderr }) => `${stdout}\n${stderr}`.includes("Wrong password for that key");
  let signing = sign(signEnv);
  const password = signEnv.TAURI_SIGNING_PRIVATE_KEY_PASSWORD;
  const withoutLineEnding = password.replace(/\r?\n$/, "");
  if (signing.status !== 0 && wrongPassword(signing) && password !== withoutLineEnding) {
    // A secret piped into GitHub from a text file may include its terminal newline.
    signing = sign({ ...signEnv, TAURI_SIGNING_PRIVATE_KEY_PASSWORD: withoutLineEnding });
  }
  if (signing.status !== 0 && wrongPassword(signing) && withoutLineEnding !== "") {
    // Tauri can generate a key without a password. An older CI secret can be left over after that change.
    signing = sign({ ...signEnv, TAURI_SIGNING_PRIVATE_KEY_PASSWORD: "" });
  }
  if (signing.error) throw new Error("Could not run the Tauri updater signer.");
  if (signing.status !== 0) {
    // Classify known failures without printing signer output around private credentials.
    const output = `${signing.stdout}\n${signing.stderr}`;
    if (wrongPassword(signing)) {
      throw new Error("The updater private key could not be decrypted with TAURI_SIGNING_PRIVATE_KEY_PASSWORD.");
    }
    if (/failed to decode base64 secret key|Missing encoded key in secret key/i.test(output)) {
      throw new Error("Tauri rejected the updater private key format.");
    }
    throw new Error(`Tauri could not sign ${name}.`);
  }

  const signature = readFileSync(`${staged}.sig`, "utf8").trim();
  const signaturePath = `${staged}.minisig`;
  writeFileSync(signaturePath, Buffer.from(signature, "base64"));
  const verification = spawnSync(
    "minisign",
    ["-V", "-H", "-q", "-p", publicKeyPath, "-x", signaturePath, "-m", staged],
    { env: verifyEnv },
  );
  if (verification.error) throw new Error("Could not run minisign to verify updater signatures.");
  if (verification.status !== 0) {
    throw new Error(`Updater signature for ${name} did not verify against the configured public key.`);
  }
  return signature;
}

export function checkUpdaterSigning({ publicKey, env = process.env }) {
  const credentials = signingEnvironment(env);
  const staging = mkdtempSync(join(tmpdir(), "whisp-updater-check-"));
  try {
    const publicKeyPath = join(staging, "whisp.pub");
    writeFileSync(publicKeyPath, decodePublicKey(publicKey));
    const payload = join(staging, "signing-check.txt");
    writeFileSync(payload, "Whisp updater signing check\n");
    signAndVerify(payload, "the credential check", publicKeyPath, credentials);
  } finally {
    rmSync(staging, { recursive: true, force: true });
  }
}

export function publishUpdater({
  artifactsDir, releaseDir, repository, tag, publicKey, manifestName, notes, env = process.env,
}) {
  if (!/^[\w.-]+\/[\w.-]+$/.test(repository || "") || !/^v\d+\.\d+\.\d+$/.test(tag || "")) {
    throw new Error("An OWNER/REPO repository and a vMAJOR.MINOR.PATCH tag are required.");
  }
  if (!/^latest-v\d+\.json$/.test(manifestName)) {
    throw new Error("The updater manifest must have a versioned latest-vN.json filename.");
  }
  const keyContents = decodePublicKey(publicKey);
  const credentials = signingEnvironment(env);

  const version = tag.slice(1);
  const assets = expectedAssets(version);
  for (const { artifact, name } of assets) {
    const source = artifact ? join(artifactsDir, artifact, "macos", name) : join(releaseDir, name);
    const info = statSync(source, { throwIfNoEntry: false });
    if (!info?.isFile() || !info.size) throw new Error(`Missing updater asset: ${name}`);
  }

  // The workflow runs this after all OS signing and packaging is complete. Stage
  // all signatures and verify them before exposing any updater manifest.
  const staging = mkdtempSync(join(tmpdir(), "whisp-updater-"));
  try {
    const publicKeyPath = join(staging, "whisp.pub");
    writeFileSync(publicKeyPath, keyContents);
    const platforms = {};

    for (const { target, artifact, name } of assets) {
      const source = artifact ? join(artifactsDir, artifact, "macos", name) : join(releaseDir, name);
      const staged = join(staging, name);
      copyFileSync(source, staged);

      const signature = signAndVerify(staged, name, publicKeyPath, credentials);

      platforms[target] = {
        url: `${upstream}/${repository}/releases/download/${tag}/${encodeURIComponent(name)}`,
        signature,
      };
    }

    for (const { artifact, name } of assets) {
      if (artifact) copyFileSync(join(staging, name), join(releaseDir, name));
      copyFileSync(join(staging, `${name}.sig`), join(releaseDir, `${name}.sig`));
    }

    const manifest = { version, notes: notes ?? "", pub_date: new Date().toISOString(), platforms };
    writeFileSync(join(releaseDir, manifestName), `${JSON.stringify(manifest, null, 2)}\n`);
    return manifest;
  } finally {
    rmSync(staging, { recursive: true, force: true });
  }
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    const configPath = process.env.WHISP_UPDATER_CONFIG || "src-tauri/tauri.conf.json";
    const config = JSON.parse(readFileSync(configPath, "utf8"));
    const publicKey = config.plugins.updater.pubkey;
    if (process.argv.includes("--check-key")) {
      checkUpdaterSigning({ publicKey });
      console.log("The updater signing key matches the app public key.");
    } else {
      const tag = process.env.WHISP_RELEASE_TAG || process.env.GITHUB_REF_NAME;
      const endpoint = new URL(config.plugins.updater.endpoints[0]);
      const changelog = readFileSync("CHANGELOG.md", "utf8");
      const notes = changelog.split(/^## /m).find((section) => section.startsWith(`${tag} `));
      const manifest = publishUpdater({
        artifactsDir: "artifacts",
        releaseDir: "release",
        repository: process.env.GITHUB_REPOSITORY,
        tag,
        publicKey,
        manifestName: endpoint.pathname.split("/").at(-1),
        notes: notes?.split("\n").slice(1).join("\n").trim(),
      });
      console.log(`Verified updater signatures for ${Object.keys(manifest.platforms).join(", ")}.`);
    }
  } catch (error) {
    console.error(error.message);
    process.exitCode = 1;
  }
}
