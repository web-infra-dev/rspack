import { execFileSync } from 'node:child_process';
import { copyFileSync, mkdirSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import platform from '../platform.cjs';
import pkg from '../package.json' with { type: 'json' };

const root = fileURLToPath(new URL('../', import.meta.url));
const output = join(root, 'dist');
const platformDir = join(output, 'platform');
mkdirSync(platformDir, { recursive: true });
const binary =
  process.argv[2] ?? join(root, 'target/release', platform.library);
copyFileSync(binary, join(platformDir, platform.library));
const manifest = {
  name: platform.name,
  version: pkg.version,
  license: pkg.license,
  os: [process.platform],
  cpu: [process.arch],
  files: [platform.library],
};
if (process.platform === 'linux')
  manifest.libc = [platform.name.endsWith('musl') ? 'musl' : 'glibc'];
writeFileSync(
  join(platformDir, 'package.json'),
  JSON.stringify(manifest, null, 2),
);
for (const [cwd, destination] of [
  [platformDir, '..'],
  [root, 'dist'],
]) {
  // Windows provides npm.cmd. Keep all shell arguments constant even when the checkout path contains spaces.
  execFileSync('npm', ['pack', '--pack-destination', destination], {
    cwd,
    stdio: 'inherit',
    shell: process.platform === 'win32',
  });
}
