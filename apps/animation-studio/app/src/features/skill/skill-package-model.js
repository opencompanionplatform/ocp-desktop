import JSZip from "jszip";
import { runSkillStaticPreflight } from "./skill-preflight-model.js";

const FIXED_ZIP_DATE = new Date(1980, 0, 1, 0, 0, 0, 0);
const TEXT_ENCODER = new TextEncoder();

/** @typedef {{path:string, encoding:"utf8"|"base64", content:string}} SkillWorkspaceFile */
/** @typedef {{path:string, bytes:Uint8Array}} SkillPackageAsset */
/** @typedef {{publisherId:string, keyId:string, publicKeyHex?:string}} PublicSigningIdentity */

/** @param {string} value */
function base64ToBytes(value) {
  const binary = atob(value);
  const bytes = new Uint8Array(binary.length);
  for (let index = 0; index < binary.length; index += 1) bytes[index] = binary.charCodeAt(index);
  return bytes;
}

/** @param {SkillWorkspaceFile} file */
function fileBytes(file) {
  return file.encoding === "base64" ? base64ToBytes(file.content) : TEXT_ENCODER.encode(file.content);
}

/** @param {Uint8Array|ArrayBuffer} bytes */
export async function sha256Hex(bytes) {
  const data = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
  const digest = await crypto.subtle.digest("SHA-256", data);
  return [...new Uint8Array(digest)].map((byte) => byte.toString(16).padStart(2, "0")).join("");
}

/**
 * @param {any} project
 * @param {PublicSigningIdentity} signingIdentity
 */
export async function buildUnsignedSkillPackage(project, signingIdentity) {
  const preflight = runSkillStaticPreflight(project);
  if (!preflight.valid) throw new TypeError("Static preflight must pass before building a Skill package.");
  if (!signingIdentity?.publisherId || !signingIdentity?.keyId) throw new TypeError("Desktop signing identity is unavailable.");

  const skillId = project.skill.id;
  const packageId = `skill.${skillId}`;
  const version = project.skill.version;
  const license = String(project.skill.license || "").trim() || "NOASSERTION";
  const assets = preflight.files
    .filter((item) => item.path.startsWith("skill/"))
    .map((file) => ({ path: `assets/${file.path}`, bytes: fileBytes(file) }));
  assets.push({
    path: "assets/SECURITY_REPORT.json",
    bytes: TEXT_ENCODER.encode(JSON.stringify({
      schema: "ocp.skill-security/1",
      skillId,
      gate: "creator-local-preflight",
      localOnly: true,
    })),
  });
  assets.push({
    path: "assets/STORE_METADATA.json",
    bytes: TEXT_ENCODER.encode(JSON.stringify({
      schema: "ocp.store-skill/1",
      skillId,
      version,
      channel: "creator-local",
    })),
  });
  assets.sort((left, right) => left.path.localeCompare(right.path));

  const declared = await Promise.all(assets.map(async (asset) => ({
    path: asset.path,
    sha256: await sha256Hex(asset.bytes),
  })));
  const manifest = {
    manifestVersion: "0.1",
    id: packageId,
    type: "skill",
    version,
    publisher: { id: signingIdentity.publisherId, keyId: signingIdentity.keyId },
    license,
    entry: "assets/skill/SKILL.md",
    assets: declared,
  };

  const zip = new JSZip();
  zip.file("manifest.json", JSON.stringify(manifest), { date: FIXED_ZIP_DATE, compression: "STORE", createFolders: false });
  for (const asset of assets) {
    zip.file(asset.path, asset.bytes, { binary: true, date: FIXED_ZIP_DATE, compression: "STORE", createFolders: false });
  }
  const bytes = await zip.generateAsync({
    type: "uint8array",
    compression: "STORE",
    platform: "DOS",
    streamFiles: false,
  });
  const blobBytes = Uint8Array.from(bytes);
  return {
    blob: new Blob([blobBytes.buffer], { type: "application/octet-stream" }),
    bytes,
    packageId,
    skillId,
    version,
    license,
    unsignedSha256: await sha256Hex(bytes),
    fileName: `${packageId}-${version}.ocp`,
  };
}

/** @param {Blob} blob */
export async function signedSkillPackageDigest(blob) {
  if (!(blob instanceof Blob) || blob.size < 1) throw new TypeError("Signed Skill package is invalid.");
  return sha256Hex(new Uint8Array(await blob.arrayBuffer()));
}
