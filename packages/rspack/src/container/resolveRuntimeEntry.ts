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
export function resolveRuntimeEntry(request: string, from: string): string {
  const options = { paths: [from] };
  const legacyEntry = require.resolve(request, options);
  let packageRoot: string;
  try {
    packageRoot = `${dirname(
      require.resolve(`${request}/package.json`, options),
    )}${sep}`;
  } catch (error) {
    if (isUnavailable(error)) return legacyEntry;
    throw error;
  }
  if (!legacyEntry.startsWith(packageRoot)) return legacyEntry;

  for (const subpath of ['bundler', 'dist/index.js']) {
    try {
      const entry = require.resolve(`${request}/${subpath}`, options);
      if (entry.startsWith(packageRoot)) return entry;
    } catch (error) {
      if (!isUnavailable(error)) throw error;
    }
  }
  return legacyEntry;
}
