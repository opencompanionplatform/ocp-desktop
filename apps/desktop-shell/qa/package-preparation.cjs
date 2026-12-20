const asar = require('@electron/asar');
const fs = require('node:fs');
const path = require('node:path');
(async () => {
  const [parentAsar, stage, output] = process.argv.slice(2);
  if (!parentAsar || !stage || !output || fs.existsSync(stage)) throw new Error('Fresh explicit staging directory required');
  fs.mkdirSync(stage, { recursive: true });
  asar.extractAll(parentAsar, stage);
  for (const name of ['dist-electron', 'dist-renderer']) {
    const target = path.resolve(stage, name);
    if (path.dirname(target) !== path.resolve(stage)) throw new Error('Staging path escaped');
    fs.rmSync(target, { recursive: true, force: true });
    fs.cpSync(path.resolve(name), target, { recursive: true });
  }
  await asar.createPackage(stage, output);
  const compiled = asar.extractFile(output, path.join('dist-electron', 'electron', 'runtime-bridge.js')).toString();
  if (!compiled.includes('preparationDraft') || !compiled.includes('chat.preparation.consume')) throw new Error('Packaged adapter missing');
  console.log('SPRINT3_ASAR_PREPARATION=PASS_PACKAGED_SCHEMA22');
})().catch(e => { console.error(e); process.exitCode = 1; });
