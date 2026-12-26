import { execFileSync } from 'node:child_process';
import { accessSync, mkdirSync, mkdtempSync, readFileSync, renameSync, rmSync, rmdirSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../', import.meta.url));
const config = JSON.parse(readFileSync(join(root, 'installer/release.json'), 'utf8'));
if (!/^\d+\.\d+\.\d+$/.test(config.version)) throw new Error('Invalid installer version.');
for (const source of Object.values(config.resources)) accessSync(join(root, source));
const unsigned = process.argv.includes('--unsigned');
const directory = join(root, 'local', 'release', ...(unsigned ? ['unsigned'] : []));
const filename = `LTAC_${config.version}_x64-setup.exe`;
mkdirSync(directory, { recursive: true });
const installed = join(process.env['ProgramFiles(x86)'] ?? 'C:/Program Files (x86)', 'NSIS', 'makensis.exe');
const compiler = process.env.LTAC_MAKENSIS || (() => {
  try { accessSync(installed); return installed; } catch { return 'makensis.exe'; }
})();
const { LTAC_SIGNING_PRIVATE_KEY, LTAC_SIGNING_PRIVATE_KEY_PASSWORD, ...buildEnv } = process.env;
if (!unsigned && !LTAC_SIGNING_PRIVATE_KEY) throw new Error('Missing LTAC_SIGNING_PRIVATE_KEY.');
const run = (command, args, env = buildEnv) => execFileSync(command, args, { cwd: root, stdio: 'inherit', env });
// An interrupted compression must not overwrite the last working installer.
const staging = mkdtempSync(join(directory, '.build-'));
const output = join(staging, filename);
try {
  run(compiler, ['/V3', '/WX', `/DVERSION=${config.version}`, `/DOUTPUT=${output}`, 'installer/LTAC.nsi']);
  if (!unsigned) {
    run('cargo', [
      'build', '--release', '--locked', '--manifest-path', 'src-tauri/Cargo.toml',
      '--example', 'sign_installer',
    ]);
    const signer = join(root, 'src-tauri', 'target', 'release', 'examples', 'sign_installer.exe');
    run(signer, [output], { ...buildEnv, LTAC_SIGNING_PRIVATE_KEY, ...(LTAC_SIGNING_PRIVATE_KEY_PASSWORD !== undefined
      ? { LTAC_SIGNING_PRIVATE_KEY_PASSWORD } : {}) });
  }
  renameSync(output, join(directory, filename));
  if (!unsigned) renameSync(`${output}.sig`, join(directory, `${filename}.sig`));
} finally {
  rmSync(output, { force: true });
  rmSync(`${output}.sig`, { force: true });
  rmdirSync(staging);
}
