import { spawnSync, execFileSync } from 'node:child_process';
import { readFileSync, writeFileSync, readdirSync, statSync, existsSync, mkdirSync, copyFileSync, symlinkSync, appendFileSync, renameSync } from 'node:fs';
import { resolve, join } from 'node:path';
import { homedir } from 'node:os';
import { createHash } from 'node:crypto';
import assert from 'node:assert/strict';

const repo = resolve(import.meta.dirname, '../..');
const [platform, variant, requestedOutput] = process.argv.slice(2);
assert(['windows', 'macos', 'macos-finalize', 'linux'].includes(platform));
assert(['official', 'partner', 'community'].includes(variant));
assert(requestedOutput);
const output = resolve(requestedOutput);
assert(output.startsWith(`${repo}/release/internal/`));
const version = JSON.parse(readFileSync(`${repo}/package.json`)).version;
assert.equal(version, JSON.parse(readFileSync(`${repo}/apps/desktop/src-tauri/tauri.conf.json`)).version);
assert.match(version, /^\d+\.\d+\.\d+$/);
const origin = variant === 'partner' ? 'https://ai.yeschoy.io' : 'https://yeschoy.com';
// 社区版：不编入 ergou 更新源，从 GitHub Releases 更新。YESCHOY_BRIDGE_TO_COMMUNITY=1 时
// official/partner 也按社区版编译（用旧通道的密钥签名），让老用户最后一次从旧通道更新到社区版。
const community = variant === 'community' || process.env.YESCHOY_BRIDGE_TO_COMMUNITY === '1';
const communityPublicKey = readFileSync(`${repo}/apps/desktop/src-tauri/community-updater.pub`, 'utf8').trim();
const prefix = `yeschoy-${version}-${variant}`;
const folder = `${output}/${platform.startsWith('macos') ? 'macos' : platform}`;
mkdirSync(`${folder}/public`, { recursive: true });
mkdirSync(`${folder}/evidence`, { recursive: true });
const log = `${folder}/evidence/${variant}-${platform}-build.log`;
const hash = path => createHash('sha256').update(readFileSync(path)).digest('hex');
const save = (name, value) => writeFileSync(`${folder}/evidence/${variant}-${name}.json`, JSON.stringify(value, null, 2) + '\n');
const env = {
  ...process.env,
  RUSTUP_TOOLCHAIN: '1.94.0',
  YESCHOY_AUTHORIZATION_PAGE_ORIGIN: origin,
  // 官方包才编入 update-channels.json 里的官方更新源；公开构建默认走 GitHub。
  YESCHOY_DISTRIBUTION: community ? 'community' : variant,
  ...(community
    ? { YESCHOY_COMMUNITY_UPDATER_PUBKEY: communityPublicKey, YESCHOY_GITHUB_REPO: 'DaydreamZXG/yeschoy' }
    : { VITE_YESCHOY_DISTRIBUTION: 'official' }),
};
if (community) delete env.VITE_YESCHOY_DISTRIBUTION;
// 远程模型目录地址（可选）：只接受 https://，空值或非 https 一律不编入，客户端只用内置目录。
const catalogUrl = (process.env.YESCHOY_MODEL_CATALOG_URL || '').trim();
if (catalogUrl && !catalogUrl.startsWith('https://')) throw new Error('YESCHOY_MODEL_CATALOG_URL must start with https://');
if (catalogUrl) env.YESCHOY_MODEL_CATALOG_URL = catalogUrl;
else delete env.YESCHOY_MODEL_CATALOG_URL;
// 模型目录签名公钥（可选）：编入后客户端只认带 .minisig 的目录；空值不编入，客户端只核对 sha256。
// 格式不对就在这里中止，免得发出一个永远验不过目录的包。minisign 公钥 = "Ed" + 8 字节 key id + 32 字节公钥。
const catalogKey = (process.env.YESCHOY_MODEL_CATALOG_PUBKEY || '').trim();
if (catalogKey) {
  const raw = Buffer.from(catalogKey, 'base64');
  if (raw.length !== 42 || raw.subarray(0, 2).toString('latin1') !== 'Ed' || raw.toString('base64') !== catalogKey) {
    throw new Error('YESCHOY_MODEL_CATALOG_PUBKEY must be the base64 line of a minisign .pub file');
  }
  env.YESCHOY_MODEL_CATALOG_PUBKEY = catalogKey;
} else delete env.YESCHOY_MODEL_CATALOG_PUBKEY;
for (const name of ['RUSTFLAGS', 'CARGO_ENCODED_RUSTFLAGS', 'CARGO_TARGET_DIR', 'TAURI_CONFIG', 'TAURI_SIGNING_PRIVATE_KEY', 'TAURI_SIGNING_PRIVATE_KEY_PASSWORD', 'APPLE_ID', 'APPLE_PASSWORD', 'APPLE_TEAM_ID', 'APPLE_API_KEY', 'APPLE_API_ISSUER', 'APPLE_API_KEY_PATH', 'APPLE_CERTIFICATE', 'APPLE_CERTIFICATE_PASSWORD', 'APPLE_SIGNING_IDENTITY']) delete env[name];
function run(command, args, overrides = {}, timeout = 1800000) {
  const result = spawnSync(command, args, { cwd: repo, env: { ...env, ...overrides }, encoding: 'utf8', maxBuffer: 16 * 1024 * 1024, timeout });
  appendFileSync(log, `${command} ${JSON.stringify(args)}\n${result.stdout || ''}${result.stderr || ''}\n`);
  assert.equal(result.status, 0, `Build step failed; see ${log}`);
  return result.stdout;
}
function snapshot() {
  const files = execFileSync('git', ['ls-files', '-c', '-o', '--exclude-standard'], { cwd: repo, encoding: 'utf8' }).trim().split('\n')
    .filter(p => /^(apps\/desktop\/|contracts\/|package.json$|pnpm-lock.yaml$|vite.config|tsconfig)/.test(p) && !p.startsWith('apps/desktop/apps/desktop/src-tauri/target/'));
  return Object.fromEntries([...new Set(files)].sort().map(p => [p, hash(`${repo}/${p}`)]));
}
function buildEvidence(target) {
  const base = `${repo}/apps/desktop/src-tauri/target/${target}/release/build`;
  const outputs = readdirSync(base).filter(n => n.startsWith('yeschoy-desktop-')).map(n => join(base, n, 'output'))
    .filter(p => existsSync(p)).sort((a, b) => statSync(b).mtimeMs - statSync(a).mtimeMs);
  const latest = outputs[0];
  assert(latest);
  assert(readFileSync(latest, 'utf8').split(/\r?\n/).includes(`cargo:rustc-env=YESCHOY_AUTHORIZATION_PAGE_ORIGIN=${origin}`));
  assert(readFileSync(latest, 'utf8').split(/\r?\n/).includes(`cargo:rustc-env=YESCHOY_DISTRIBUTION=${community ? 'community' : variant}`));
  copyFileSync(latest, `${folder}/evidence/${variant}-${target}-build-output.txt`);
  return { target, authorizationPageOrigin: origin, buildOutputSha256: hash(latest), output: latest };
}
function sign(path) {
  run('node', [`${repo}/deploy/self-update/local-signing.mjs`, 'sign', variant, path]);
}
const before = snapshot();
const commit = execFileSync('git', ['rev-parse', 'HEAD'], { cwd: repo, encoding: 'utf8' }).trim();
if (platform === 'windows') {
  const destination = `${folder}/public/${prefix}-windows-x86_64-installer.exe`;
  assert(!existsSync(destination), 'Refusing to replace an existing installer');
  const zig = process.env.YESCHOY_ZIG || `${homedir()}/.cache/uv/archive-v0/9UrQOgeLIxroVAWO/ziglang/zig`;
  run(process.env.YESCHOY_CARGO_XWIN || `${homedir()}/.local/bin/cargo-xwin`, ['build', '--manifest-path', 'apps/desktop/src-tauri/Cargo.toml', '--release', '--target', 'x86_64-pc-windows-msvc', '--bin', 'yeschoy-desktop', '--features', 'custom-protocol', '--locked', '--offline'], {
    // Linux CI uses clang-cl: its xwin sysroot has the case-variant header links
    // (Windows.h) that a case-insensitive Mac disk never needed.
    XWIN_CROSS_COMPILER: process.env.YESCHOY_XWIN_CROSS_COMPILER || 'clang', STATIC_VCRUNTIME: 'false', RUSTFLAGS: '-C target-feature=+crt-static -C target-feature=+crt-static',
    CARGO_TARGET_DIR: `${repo}/apps/desktop/src-tauri/target`, RC: `${repo}/deploy/self-update/llvm-rc`, YESCHOY_ZIG: zig,
  });
  const build = buildEvidence('x86_64-pc-windows-msvc');
  const resource = resolve(build.output, '../out/resource.rc');
  assert(readFileSync(resource, 'utf8').includes(`FILEVERSION ${version.split('.').join(', ')}, 0`));
  assert(statSync(resolve(resource, '../resource.lib')).size > 0);
  const exe = `${repo}/apps/desktop/src-tauri/target/x86_64-pc-windows-msvc/release/yeschoy-desktop.exe`;
  const binary = readFileSync(exe), pe = binary.readUInt32LE(0x3c);
  assert.equal(binary.readUInt16LE(pe + 4), 0x8664);
  assert.equal(binary.readUInt16LE(pe + 24 + 68), 2);
  assert(binary.includes(Buffer.from(version, 'utf16le')));
  const payload = `${folder}/${prefix}-payload.exe`;
  copyFileSync(exe, payload);
  // CI points these at its own pinned tools; the defaults are the local Mac paths.
  const nsis = process.env.YESCHOY_NSIS_HOME || `${repo}/release/internal/0.4.15-partner-ai-yeschoy-04382354/tooling/makensis/3.12`;
  // 正式包把微软的 WebView2 在线安装器一起打进去，装的时候缺了才运行。
  // makensis 在脚本所在目录找文件，所以给它绝对路径；先下到 .part，下完整了才改名，下载中断后重跑不会拿到半截文件。
  const webview2 = resolve(process.env.YESCHOY_WEBVIEW2_BOOTSTRAPPER || `${folder}/MicrosoftEdgeWebview2Setup.exe`);
  if (!existsSync(webview2)) {
    run('curl', ['-fsSL', '--retry', '3', '-o', `${webview2}.part`, 'https://go.microsoft.com/fwlink/p/?LinkId=2124703']);
    renameSync(`${webview2}.part`, webview2);
  }
  const bootstrapper = readFileSync(webview2);
  assert.equal(bootstrapper.toString('latin1', 0, 2), 'MZ', 'WebView2 bootstrapper is not a Windows executable');
  assert(bootstrapper.length > 500000, 'WebView2 bootstrapper looks truncated');
  run(`${nsis}/bin/makensis`, [`-DAPP_EXE=${payload}`, `-DWEBVIEW2_BOOTSTRAPPER=${webview2}`, `-DOUTPUT_EXE=${destination}`, `-DAPP_ICON=${repo}/apps/desktop/src-tauri/icons/icon.ico`, `-DAPP_VERSION=${version}`, 'apps/desktop/src-tauri/windows/installer.nsi'], { NSISDIR: `${nsis}/share/nsis` });
  sign(destination);
  save('build-inspection', { platform, variant, version, commit, authorizationPageOrigin: origin, build, resourceSha256: hash(resource), payloadSha256: hash(payload), webview2BootstrapperSha256: hash(webview2), installerSha256: hash(destination), codeSigned: false, updaterSignatureCreated: true, installedApplicationLaunched: false });
} else if (platform === 'macos') {
  const stage = `${folder}/${variant}-stage`;
  assert(!existsSync(`${stage}/YesChoy.app`));
  const config = `${folder}/build-config.json`;
  writeFileSync(config, JSON.stringify({ bundle: { active: true, createUpdaterArtifacts: false, macOS: { hardenedRuntime: true, signingIdentity: 'Developer ID Application: xiangguo Zheng (BRG82P5ZB7)' } } }));
  run('pnpm', ['exec', 'tauri', 'build', '--ci', '--target', 'universal-apple-darwin', '--bundles', 'app', '--config', config, '--', '--locked', '--offline']);
  mkdirSync(stage, { recursive: true });
  const app = `${stage}/YesChoy.app`;
  run('ditto', [`${repo}/apps/desktop/src-tauri/target/universal-apple-darwin/release/bundle/macos/YesChoy.app`, app]);
  symlinkSync('/Applications', `${stage}/Applications`);
  run('codesign', ['--verify', '--deep', '--strict', '--all-architectures', app]);
  const binary = `${app}/Contents/MacOS/yeschoy-desktop`;
  const architectures = run('lipo', ['-archs', binary]).trim().split(/\s+/).sort();
  assert.deepEqual(architectures, ['arm64', 'x86_64']);
  const plist = JSON.parse(run('plutil', ['-convert', 'json', '-o', '-', `${app}/Contents/Info.plist`]));
  assert.equal(plist.CFBundleShortVersionString, version);
  assert.equal(plist.CFBundleIdentifier, 'com.yeschoy.desktop');
  save('build-inspection', { flavor: variant, variant, version, commit, authorizationPageOrigin: origin, appPath: app, architectures, binarySha256: hash(binary), builds: ['x86_64-apple-darwin', 'aarch64-apple-darwin'].map(buildEvidence), installedApplicationLaunched: false });
} else if (platform === 'linux') {
  // 社区版只出 x86_64：AppImage 能自己换成新版，deb 给习惯用包管理器的人。
  const target = 'x86_64-unknown-linux-gnu';
  const destination = { appimage: `${folder}/public/${prefix}-linux-x86_64.AppImage`, deb: `${folder}/public/${prefix}-linux-x86_64.deb` };
  for (const path of Object.values(destination)) assert(!existsSync(path), 'Refusing to replace an existing installer');
  const config = `${folder}/build-config.json`;
  writeFileSync(config, JSON.stringify({ bundle: { active: true, createUpdaterArtifacts: false } }));
  run('pnpm', ['exec', 'tauri', 'build', '--ci', '--target', target, '--bundles', 'appimage,deb', '--config', config, '--', '--locked', '--offline']);
  const bundle = `${repo}/apps/desktop/src-tauri/target/${target}/release/bundle`;
  const only = (dir, extension) => {
    const found = readdirSync(`${bundle}/${dir}`).filter(name => name.endsWith(extension) && name.includes(`_${version}_`));
    assert.equal(found.length, 1, `expected one ${extension} in ${bundle}/${dir}, got ${found}`);
    return `${bundle}/${dir}/${found[0]}`;
  };
  copyFileSync(only('appimage', '.AppImage'), destination.appimage);
  copyFileSync(only('deb', '.deb'), destination.deb);
  const elf = readFileSync(`${repo}/apps/desktop/src-tauri/target/${target}/release/yeschoy-desktop`);
  assert.equal(elf.toString('latin1', 1, 4), 'ELF');
  assert.equal(elf.readUInt16LE(18), 0x3e);
  const control = run('dpkg-deb', ['--field', destination.deb, 'Package', 'Version', 'Architecture']);
  assert.match(control, new RegExp(`^Version: ${version.replaceAll('.', '\\.')}$`, 'm'));
  assert.match(control, /^Architecture: amd64$/m);
  sign(destination.appimage);
  sign(destination.deb);
  save('build-inspection', { platform, variant, version, commit, authorizationPageOrigin: origin, build: buildEvidence(target), appImageSha256: hash(destination.appimage), debSha256: hash(destination.deb), updaterSignatureCreated: true, installedApplicationLaunched: false });
} else {
  const verification = JSON.parse(readFileSync(`${folder}/evidence/${variant}-verification.json`));
  assert.equal(verification.dmgNotaryStatus, 'Accepted');
  assert.equal(verification.version, version);
  const tar = `${folder}/public/${prefix}-macos-universal.app.tar.gz`;
  assert(!existsSync(tar));
  run('/usr/bin/tar', ['-czf', tar, '-C', `${folder}/${variant}-stage`, 'YesChoy.app'], { COPYFILE_DISABLE: '1' });
  sign(tar);
  sign(`${folder}/public/${prefix}-macos-universal-installer.dmg`);
}
assert.deepEqual(snapshot(), before, 'Application source changed during build');
save(`${platform}-source`, { commit, version, variant, pathHashes: before, sourceSha256: createHash('sha256').update(JSON.stringify(before)).digest('hex') });
console.log(JSON.stringify({ platform, variant, version, output: folder, status: 'built', runtimeSmokeTestPerformed: false }));
