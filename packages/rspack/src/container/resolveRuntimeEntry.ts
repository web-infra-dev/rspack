import { createRequire } from 'node:module';
import { dirname, sep } from 'node:path';

const require = createRequire(import.meta.url);

function isUnavailable(error: unknown): boolean {
  return (
    error !== null &&
    typeof error === 'object' &&
    'code' in error &&
    (error.code === 'MODULE_NOT_FOUND' ||
      error.code === 'ERR_PACKAGE_PATH_NOT_EXPORTED')
  );
}

// Select the package using the existing require resolution first. Optional ESM
// entries must belong to that same package, including for nested implementations.
export function resolveRuntimeEntry(
  request: string,
  from: string,
): { path: string; publicSubpath?: string } {
  const options = { paths: [from] };
  const legacyEntry = require.resolve(request, options);
  let packageRoot: string;
  try {
    packageRoot = `${dirname(
      require.resolve(`${request}/package.json`, options),
    )}${sep}`;
  } catch (error) {
    if (isUnavailable(error)) return { path: legacyEntry };
    throw error;
  }
  if (!legacyEntry.startsWith(packageRoot)) return { path: legacyEntry };

  // The runtime's older ESM entries have named exports only. Its dedicated
  // interop entry also preserves the default namespace accepted by the CJS root.
  const subpaths =
    request === '@module-federation/runtime'
      ? ['bundler-interop']
      : ['bundler', 'dist/index.js'];
  for (const subpath of subpaths) {
    try {
      const entry = require.resolve(`${request}/${subpath}`, options);
      if (entry.startsWith(packageRoot)) {
        return { path: entry, publicSubpath: subpath };
      }
    } catch (error) {
      if (!isUnavailable(error)) throw error;
    }
  }
  return { path: legacyEntry };
}
