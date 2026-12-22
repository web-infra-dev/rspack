import { pathToFileURL } from 'node:url';
import type {
  JsSwcNextPluginDescriptor,
  JsSwcNextResolvePlanRequest,
  JsSwcNextRunPassRequest,
  JsTask,
} from '@rspack/binding';
// @ts-expect-error Internal SWC Next transport has no d.ts for js-plugins.
import { createJsPluginRunner } from '@swc-next/protocol/js-plugins';
import { encodeSource } from '@swc-next/protocol/source';
import { encodeTransformApiOptions } from '@swc-next/protocol/transform';
import type { Compiler } from '../../Compiler';
import { requireCjsModule } from '../../loader-runner/loadLoader';

type SwcNextPluginRunner = {
  plan: Uint8Array;
  run: (
    transformSyncBinding: (
      sourceBytes: Uint8Array,
      sourceUtf16Len: number,
      config: Uint8Array,
      plan: Uint8Array,
      onPass: (
        passIndex: number,
        astBuffer: Uint8Array,
        semanticBuffer?: Uint8Array,
      ) => Uint8Array,
    ) => Uint8Array,
    source: string,
    encodedSource: Uint8Array,
    config: Uint8Array,
  ) => Uint8Array;
};

const loadedPluginCache = new Map<string, Promise<unknown>>();
const pluginRunnerCache = new Map<
  string,
  Promise<SwcNextPluginRunner | null>
>();

function unwrapPluginExport(mod: unknown, pluginPath: string): unknown {
  const exported =
    mod && typeof mod === 'object' && 'default' in mod
      ? (mod as { default: unknown }).default
      : mod;
  const plugin = typeof exported === 'function' ? exported() : exported;
  if (!plugin || typeof plugin !== 'object') {
    throw new Error(
      `SWC Next plugin '${pluginPath}' must export a plugin object (or a zero-arg factory returning one)`,
    );
  }
  return plugin;
}

async function loadPluginModule(
  descriptor: JsSwcNextPluginDescriptor,
  compiler?: Compiler,
): Promise<unknown> {
  if (IS_BROWSER) {
    const mod = compiler!.__internal_browser_require(descriptor.path);
    return unwrapPluginExport(mod, descriptor.path);
  }
  const cacheKey = `${descriptor.moduleType ?? ''}\0${descriptor.path}`;
  let pending = loadedPluginCache.get(cacheKey);
  if (!pending) {
    pending = (async () => {
      if (descriptor.moduleType === 'module') {
        const mod = await import(pathToFileURL(descriptor.path).href);
        return unwrapPluginExport(mod, descriptor.path);
      }
      try {
        const mod = requireCjsModule(descriptor.path);
        return unwrapPluginExport(mod, descriptor.path);
      } catch (err) {
        const code = (err as NodeJS.ErrnoException | undefined)?.code;
        if (code === 'ERR_REQUIRE_ESM' || code === 'ERR_REQUIRE_ASYNC_MODULE') {
          const mod = await import(pathToFileURL(descriptor.path).href);
          return unwrapPluginExport(mod, descriptor.path);
        }
        throw err;
      }
    })();
    pending.catch(() => {
      loadedPluginCache.delete(cacheKey);
    });
    loadedPluginCache.set(cacheKey, pending);
  }
  return pending;
}

function getRunnerCacheKey(plugins: JsSwcNextPluginDescriptor[]): string {
  return plugins
    .map((plugin) => `${plugin.moduleType ?? ''}\0${plugin.path}`)
    .join('\n');
}

async function getOrCreatePluginRunner(
  plugins: JsSwcNextPluginDescriptor[],
  compiler?: Compiler,
): Promise<SwcNextPluginRunner | null> {
  if (IS_BROWSER) {
    const loaded = await Promise.all(
      plugins.map((plugin) => loadPluginModule(plugin, compiler)),
    );
    return createJsPluginRunner(loaded) as SwcNextPluginRunner | null;
  }
  const key = getRunnerCacheKey(plugins);
  let pending = pluginRunnerCache.get(key);
  if (!pending) {
    pending = (async () => {
      const loaded = await Promise.all(
        plugins.map((plugin) => loadPluginModule(plugin, compiler)),
      );
      return createJsPluginRunner(loaded) as SwcNextPluginRunner | null;
    })();
    pending.catch(() => {
      pluginRunnerCache.delete(key);
    });
    pluginRunnerCache.set(key, pending);
  }
  return pending;
}

export async function executeSwcNextResolvePlan(
  request: JsSwcNextResolvePlanRequest,
  compiler?: Compiler,
): Promise<Buffer> {
  const runner = await getOrCreatePluginRunner(request.plugins, compiler);
  if (!runner) {
    return Buffer.alloc(0);
  }
  return Buffer.from(runner.plan);
}

export async function executeSwcNextRunPass(
  request: JsSwcNextRunPassRequest,
  compiler?: Compiler,
): Promise<Buffer> {
  const runner = await getOrCreatePluginRunner(request.plugins, compiler);
  if (!runner) {
    throw new Error('SWC Next plugin runner is empty for non-empty pass');
  }
  const source = request.source;
  const passIndex = request.passIndex;
  const astBuffer = request.takeAstBuffer();
  const semanticBuffer = request.takeSemanticBuffer() ?? undefined;
  const config = encodeTransformApiOptions(
    { sourceMap: request.sourceMap },
    true,
  );

  // Copy out of `@swc-next/protocol/ast/encode`'s reusable scratch buffer.
  const edited = runner.run(
    (_sourceBytes, _sourceUtf16Len, _config, _plan, onPass) =>
      onPass(passIndex, astBuffer, semanticBuffer),
    source,
    encodeSource(source),
    config.slice(),
  );
  return Buffer.from(edited);
}

export function createSwcNextTaskRunner(compiler?: Compiler) {
  return (task: JsTask): Promise<Buffer> => {
    switch (task.type) {
      case 'SwcNextResolvePlan':
        return executeSwcNextResolvePlan(task.request, compiler);
      case 'SwcNextRunPass':
        return executeSwcNextRunPass(task.request, compiler);
      default:
        return Promise.reject(
          new Error(
            `Unexpected SWC Next task type: ${(task as { type: string }).type}`,
          ),
        );
    }
  };
}
