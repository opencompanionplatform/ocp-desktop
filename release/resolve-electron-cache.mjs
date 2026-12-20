// Resolve the exact lockfile-pinned Electron distribution, never an unpacked substitute.
import { createHash } from 'node:crypto';
import { createReadStream, promises as fs } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const json = async file => JSON.parse(await fs.readFile(file, 'utf8'));
async function digest(file) {
  const hash = createHash('sha256');
  for await (const chunk of createReadStream(file)) hash.update(chunk);
  return hash.digest('hex');
}
async function entries(dir) {
  try { return await fs.readdir(dir, { withFileTypes: true }); }
  catch (e) { if (e.code === 'ENOENT') return []; throw e; }
}
export async function resolveElectronZip({ shellRoot, arch, cacheRoot }) {
  if (!['arm64', 'x64'].includes(arch)) throw new Error('Unsupported Electron architecture');
  const lock = await json(path.join(shellRoot, 'package-lock.json'));
  const version = lock.packages?.['node_modules/electron']?.version;
  if (!/^\d+\.\d+\.\d+$/.test(version ?? '')) throw new Error('Missing exact Electron lockfile version');
  const installed = path.join(shellRoot, 'node_modules', 'electron');
  if ((await json(path.join(installed, 'package.json'))).version !== version) throw new Error('Installed Electron version differs from lockfile');
  const name = `electron-v${version}-win32-${arch}.zip`;
  const expected = (await json(path.join(installed, 'checksums.json')))[name];
  if (!/^[a-f0-9]{64}$/.test(expected ?? '')) throw new Error(`Missing Electron checksum for ${name}`);
  if (!cacheRoot) return null;
  const root = path.resolve(cacheRoot);
  const top = await entries(root);
  const dirs = [root, ...top.filter(e => e.isDirectory() && !e.isSymbolicLink() && /^[a-f0-9]{64}$/.test(e.name)).map(e => path.join(root, e.name)).sort()];
  const valid = [];
  for (const dir of dirs) {
    const file = path.join(dir, name);
    let stat;
    try { stat = await fs.lstat(file); } catch (e) { if (e.code === 'ENOENT') continue; throw e; }
    if (!stat.isFile() || stat.isSymbolicLink()) throw new Error(`Electron cache candidate is not a regular file: ${file}`);
    if (await digest(file) !== expected) throw new Error(`Electron cache SHA256 mismatch: ${file}`);
    valid.push(file);
  }
  return valid[0] ?? null;
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    const [shellRoot, arch] = process.argv.slice(2);
    const cacheRoot = process.env.ELECTRON_CACHE || (process.env.LOCALAPPDATA ? path.join(process.env.LOCALAPPDATA, 'electron', 'Cache') : undefined);
    const result = await resolveElectronZip({ shellRoot, arch, cacheRoot });
    if (result) console.log(result);
  } catch (e) { console.error(e.message); process.exitCode = 1; }
}
