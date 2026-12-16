const platform = process.platform;
const arch = process.arch;
let suffix;
let library;
switch (platform) {
  case 'darwin':
    suffix = `darwin-${arch}`;
    library = 'librspack_oxc_loader.dylib';
    break;
  case 'win32':
    suffix = `win32-${arch}-msvc`;
    library = 'rspack_oxc_loader.dll';
    break;
  case 'linux': {
    const libc = process.report.getReport().header.glibcVersionRuntime
      ? 'gnu'
      : 'musl';
    suffix = `linux-${arch}-${libc}`;
    library = 'librspack_oxc_loader.so';
    break;
  }
}
const name = `@rspack/native-oxc-loader-${suffix}`;
if (!Object.hasOwn(require('./package.json').optionalDependencies, name)) {
  throw new Error(
    `Unsupported native Oxc loader platform: ${platform} ${arch} (${suffix})`,
  );
}
module.exports = { name, library };
