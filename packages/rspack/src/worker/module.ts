import { createRequire } from 'node:module';
import type { Compiler } from '../Compiler';

const require = createRequire(import.meta.url);

const IMPORT_ONLY_CODES = new Set([
  'ERR_REQUIRE_ESM',
  'ERR_REQUIRE_ASYNC_MODULE',
]);

async function loadWorkerModule(
  module: string,
  compiler: Compiler | undefined,
): Promise<unknown> {
  if (IS_BROWSER) {
    return compiler!.__internal_browser_require(module);
  }

  try {
    return require(module);
  } catch (error) {
    const code = (error as NodeJS.ErrnoException | undefined)?.code;
    if (!code || !IMPORT_ONLY_CODES.has(code)) throw error;
    const { pathToFileURL } = process.getBuiltinModule('node:url');
    return import(pathToFileURL(module).href);
  }
}

export async function callWorkerModule(
  module: string,
  method: string,
  args: unknown[],
  compiler?: Compiler,
): Promise<unknown> {
  const exports = (await loadWorkerModule(module, compiler)) as
    Record<string, unknown> | undefined;
  const fn = exports?.[method];
  if (typeof fn !== 'function') {
    throw new Error(`${module} has no export named ${method}`);
  }
  return Reflect.apply(fn, undefined, args);
}
