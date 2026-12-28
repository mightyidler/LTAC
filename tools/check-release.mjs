import assert from 'node:assert/strict';
import { readFile, access } from 'node:fs/promises';
import { execFileSync } from 'node:child_process';
import { mkdtemp } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const read = path => readFile(new URL(`../${path}`, import.meta.url), 'utf8');
const pkg = JSON.parse(await read('package.json'));
const lock = JSON.parse(await read('package-lock.json'));
const config = JSON.parse(await read('installer/release.json'));
const version = pkg.version;
assert.equal(config.version, version);
assert.equal(lock.version, version);
assert.equal(lock.packages[''].version, version);
for (const path of ['Cargo.toml', 'src-tauri/Cargo.toml']) {
  assert.equal((await read(path)).match(/^version = "([^"]+)"/m)[1], version, path);
}
const recipe = await read('installer/LTAC.nsi');
assert.match(recipe, /^RequestExecutionLevel admin$/m);
assert.match(recipe, /!insertmacro Service Install/);
assert.match(recipe, /Sysnative\\WindowsPowerShell\\.*Manage-Service\.ps1/);
assert.match(recipe, /Function \.onInstFailed[\s\S]*?\$UpdatePaused == 1\s+!insertmacro UpdateGuard Resume/);
assert.match(recipe, /!insertmacro UpdateGuard Pause[\s\S]*?StrCpy \$UpdatePaused 1[\s\S]*?!insertmacro Service Stop/);
assert.match(await read('tools/Update-LTAC.ps1'), /'Pause' -and -not \$wasEnabled\) \{ exit 2 \}/);
assert.match(recipe, /!insertmacro Service Stop\s+StrCpy \$UpdatePaused 0\s+ClearErrors\s+File .*LTAC\.exe/);
const serviceHelper = await read('tools/Manage-Service.ps1');
assert.match(serviceHelper, /Is64BitProcess/);
assert.match(serviceHelper, /\$process\.Path -eq \$candidate\.ExecutablePath/);
assert.match(serviceHelper, /::Open\(\$file, 'Open', 'ReadWrite', 'None'\)[\s\S]*Stop-Service/);
assert.match(recipe, /!insertmacro Service Remove/);
assert.doesNotMatch(recipe, /WebView|nsis_tauri_utils/i);
assert.equal(config.resources['ltac-service.exe'], 'target/release/ltac-service.exe');
assert.doesNotMatch(await read('package-lock.json'), /@tauri-apps\//);
const desktopLock = await read('src-tauri/Cargo.lock');
assert.match(desktopLock, /^name = "gpui"$/m);
assert.doesNotMatch(desktopLock, /^name = "(?:tauri|wry|webview2-com)"$/m);
if (process.argv.includes('--package')) {
  for (const path of Object.values(config.resources)) {
    await access(new URL(`../${path}`, import.meta.url));
  }
  const { readdir } = await import('node:fs/promises');
  const directory = new URL(process.argv.includes('--unsigned') ? '../local/release/unsigned/' : '../local/release/', import.meta.url);
  const installers = (await readdir(directory)).filter(name => name.endsWith('-setup.exe') && name.includes(`_${version}_`));
  assert.equal(installers.length, 1);
  assert.ok(installers[0].includes(`_${version}_`));
  if (!process.argv.includes('--unsigned')) assert.ok((await readFile(new URL(`${installers[0]}.sig`, directory), 'utf8')).trim());
  // Extract without installing or executing anything. Compare every bundled
  // resource with its exact source, so a stale service cannot ship unnoticed.
  const output = await mkdtemp(join(tmpdir(), 'ltac-package-'));
  let sevenZip = '7z.exe';
  try { await access('C:/Program Files/7-Zip/7z.exe'); sevenZip = 'C:/Program Files/7-Zip/7z.exe'; } catch {}
  const { fileURLToPath } = await import('node:url');
  execFileSync(sevenZip, ['x', fileURLToPath(new URL(installers[0], directory)), `-o${output}`, '-y'], { stdio: 'pipe' });
  for (const [destination, source] of Object.entries(config.resources)) {
    assert.deepEqual(await readFile(join(output, destination)), await readFile(new URL(`../${source}`, import.meta.url)), `${destination} must match the release build`);
  }
  console.log('NSIS extraction: LTAC.exe, service, CLI, and installer script match the release sources.');
}
console.log(`LTAC ${version}: version consistency and installer resources passed.`);
