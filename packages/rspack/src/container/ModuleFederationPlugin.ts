import { realpathSync } from 'node:fs';
import { createRequire } from 'node:module';
import { resolve } from 'node:path';
import type { Compiler } from '../Compiler';
import { createCompilerRuntimeGlobals } from '../RuntimeGlobals';
import type { ExternalsType } from '../config';
import type {
  ShareFallback,
  ShareFallbackVariants,
} from '../sharing/IndependentSharedPlugin';
import type { SharedConfig, ShareScope } from '../sharing/SharePlugin';
import { TreeShakingSharedPlugin } from '../sharing/TreeShakingSharedPlugin';
import { isRequiredVersion } from '../sharing/utils';
import { contextify } from '../util/identifier';
import {
  ModuleFederationManifestPlugin,
  type ModuleFederationManifestPluginOptions,
} from './ModuleFederationManifestPlugin';
import type { ModuleFederationPluginV1BaseOptions } from './ModuleFederationPluginV1';
import {
  type ModuleFederationRuntimeExperimentsOptions,
  ModuleFederationRuntimePlugin,
} from './ModuleFederationRuntimePlugin';
import { parseOptions } from './options';

const require = createRequire(import.meta.url);
const MF_RUNTIME_CONTEXT = '@rspack/mf-context';
const MF_RUNTIME_LOADER = '@module-federation/runtime/rspack.js';

declare const MF_RUNTIME_CODE: string;

export interface ModuleFederationPluginOptions extends Omit<
  ModuleFederationPluginV1BaseOptions<true>,
  'enhanced'
> {
  runtimePlugins?: RuntimePlugins;
  /** Remove unused federation runtime code from all entries, or matching entry names. Defaults to false. */
  removeUnusedRuntime?: boolean | RegExp;
  implementation?: string;
  shareStrategy?: 'version-first' | 'loaded-first';
  manifest?: ModuleFederationManifestPluginOptions;
  injectTreeShakingUsedExports?: boolean;
  treeShakingSharedDir?: string;
  treeShakingSharedExcludePlugins?: string[];
  treeShakingSharedPlugins?: string[];
  experiments?: ModuleFederationRuntimeExperimentsOptions;
}
export type RuntimePlugins = string[] | [string, Record<string, unknown>][];

export class ModuleFederationPlugin {
  private _treeShakingSharedPlugin?: TreeShakingSharedPlugin;

  constructor(private _options: ModuleFederationPluginOptions) {}

  apply(compiler: Compiler) {
    const { rspack } = compiler;
    const paths = getPaths(this._options, compiler);
    compiler.options.resolve.alias = {
      '@module-federation/runtime-tools': paths.runtimeTools,
      '@module-federation/runtime': paths.runtime,
      ...compiler.options.resolve.alias,
    };

    const sharedOptions = getSharedOptions(this._options);
    const treeShakingEntries = sharedOptions.filter(
      ([, config]) => config.treeShaking,
    );
    const runtimeVirtualPath =
      treeShakingEntries.length > 0
        ? getRuntimeVirtualPath(this._options, compiler)
        : undefined;
    if (runtimeVirtualPath) {
      // Scope the alias to the runtime's matchResource. A replacement plugin can
      // change the virtual file's context for user-supplied relative imports.
      compiler.options.module.rules.push({
        resource: MF_RUNTIME_LOADER,
        resolve: { alias: { [MF_RUNTIME_CONTEXT]: compiler.context } },
      });
    }
    const runtimeVirtualPlugin = runtimeVirtualPath
      ? new rspack.experiments.VirtualModulesPlugin({
          [runtimeVirtualPath]: getDefaultEntryRuntimeSource(
            paths,
            this._options,
            compiler,
            'virtual',
          ),
        })
      : undefined;
    runtimeVirtualPlugin?.apply(compiler);
    const updateRuntimeShareFallbacks = (
      _buildAssets: ShareFallback,
      variants: ShareFallbackVariants,
    ) => {
      if (!runtimeVirtualPath || !runtimeVirtualPlugin) {
        return;
      }
      const runtimeBuildAssets = Object.fromEntries(
        Object.entries(variants).map(([shareKey, entries]) => [
          shareKey,
          entries.map(({ entry, version, globalName, shareScope, layer }) => [
            entry,
            version,
            globalName,
            { shareScope, layer },
          ]),
        ]),
      ) as ShareFallback;
      runtimeVirtualPlugin.writeModule(
        runtimeVirtualPath,
        getDefaultEntryRuntimeSource(
          paths,
          this._options,
          compiler,
          'virtual',
          runtimeBuildAssets,
          variants,
        ),
      );
    };
    if (treeShakingEntries.length > 0) {
      this._treeShakingSharedPlugin = new TreeShakingSharedPlugin({
        mfConfig: this._options,
        secondary: false,
        onBuildAssets: updateRuntimeShareFallbacks,
      });
      this._treeShakingSharedPlugin.apply(compiler);
    }

    const asyncStartup = this._options.experiments?.asyncStartup ?? false;
    const runtimeExperiments: ModuleFederationRuntimeExperimentsOptions = {
      asyncStartup,
    };
    let runtimePluginApplied = false;
    compiler.hooks.beforeRun.tap(
      {
        name: 'ModuleFederationPlugin',
        stage: 100,
      },
      () => {
        if (runtimePluginApplied) return;
        runtimePluginApplied = true;
        const entryRuntime = runtimeVirtualPath
          ? getDefaultEntryRuntimeRequest(runtimeVirtualPath)
          : getDefaultEntryRuntime(paths, this._options, compiler);
        new ModuleFederationRuntimePlugin({
          entryRuntime,
          removeUnusedRuntime: this._options.removeUnusedRuntime,
          experiments: runtimeExperiments,
        }).apply(compiler);
      },
    );
    compiler.hooks.watchRun.tap(
      {
        name: 'ModuleFederationPlugin',
        stage: 100,
      },
      () => {
        if (runtimePluginApplied) return;
        runtimePluginApplied = true;
        const entryRuntime = runtimeVirtualPath
          ? getDefaultEntryRuntimeRequest(runtimeVirtualPath)
          : getDefaultEntryRuntime(paths, this._options, compiler);
        new ModuleFederationRuntimePlugin({
          entryRuntime,
          removeUnusedRuntime: this._options.removeUnusedRuntime,
          experiments: runtimeExperiments,
        }).apply(compiler);
      },
    );

    // Keep v1 options isolated from v2-only fields like `experiments`.
    const v1Options: ModuleFederationPluginV1BaseOptions<true> & {
      enhanced: true;
    } = {
      name: this._options.name,
      exposes: this._options.exposes,
      filename: this._options.filename,
      library: this._options.library,
      remoteType: this._options.remoteType,
      remotes: this._options.remotes,
      runtime: this._options.runtime,
      shareScope: this._options.shareScope,
      shared: this._options.shared,
      enhanced: true,
    };
    new rspack.container.ModuleFederationPluginV1(v1Options).apply(compiler);

    if (this._options.manifest) {
      new ModuleFederationManifestPlugin(this._options).apply(compiler);
    }
  }
}

interface RuntimePaths {
  runtimeTools: string;
  bundlerRuntime: string;
  runtime: string;
}

interface RemoteInfo {
  alias: string;
  name?: string;
  entry?: string;
  externalType: ExternalsType;
  shareScope: ShareScope;
}

type RemoteInfos = Record<string, RemoteInfo[]>;

export function getRemoteInfos(
  options: ModuleFederationPluginOptions,
): RemoteInfos {
  if (!options.remotes) {
    return {};
  }

  function extractUrlAndGlobal(key: string, urlAndGlobal: string) {
    const index = urlAndGlobal.indexOf('@');
    if (index <= 0 || index === urlAndGlobal.length - 1) {
      throw new Error(
        `[ModuleFederationPlugin] remotes[${JSON.stringify(key)}] must use the format "<global>@<url>" for a script remote. Received ${JSON.stringify(urlAndGlobal)}.`,
      );
    }
    return [
      urlAndGlobal.substring(index + 1),
      urlAndGlobal.substring(0, index),
    ] as const;
  }

  function getExternalTypeFromExternal(external: string) {
    if (/^[a-z0-9-]+ /.test(external)) {
      const idx = external.indexOf(' ');
      return [
        external.slice(0, idx) as ExternalsType,
        external.slice(idx + 1),
      ] as const;
    }
    return null;
  }

  function getExternal(external: string) {
    const result = getExternalTypeFromExternal(external);
    if (result === null) {
      return [remoteType, external] as const;
    }
    return result;
  }

  const remoteType =
    options.remoteType ||
    (options.library ? (options.library.type as ExternalsType) : 'script');

  const remotes = parseOptions(
    options.remotes,
    (item) => ({
      external: Array.isArray(item) ? item : [item],
      shareScope: options.shareScope ?? 'default',
    }),
    (item) => ({
      external: Array.isArray(item.external) ? item.external : [item.external],
      shareScope: item.shareScope || options.shareScope || 'default',
    }),
  );

  const remoteInfos: Record<string, RemoteInfo[]> = {};
  for (const [key, config] of remotes) {
    for (const external of config.external) {
      const [externalType, externalRequest] = getExternal(external);
      remoteInfos[key] ??= [];
      if (externalType === 'script') {
        const [url, global] = extractUrlAndGlobal(key, externalRequest);
        remoteInfos[key].push({
          alias: key,
          name: global,
          entry: url,
          externalType,
          shareScope: config.shareScope,
        });
      } else {
        remoteInfos[key].push({
          alias: key,
          name: undefined,
          entry: undefined,
          externalType,
          shareScope: config.shareScope,
        });
      }
    }
  }
  return remoteInfos;
}

function getRuntimePlugins(options: ModuleFederationPluginOptions) {
  return options.runtimePlugins ?? [];
}

function getSharedOptions(
  options: ModuleFederationPluginOptions,
): [string, SharedConfig][] {
  if (!options.shared) return [];
  return parseOptions<SharedConfig, SharedConfig>(
    options.shared,
    (item, key) => {
      if (typeof item !== 'string') {
        throw new Error('Unexpected array in shared');
      }
      return item === key || !isRequiredVersion(item)
        ? { import: item }
        : { import: key, requiredVersion: item };
    },
    (item) => item,
  );
}

function getPaths(
  options: ModuleFederationPluginOptions,
  compiler: Compiler,
): RuntimePaths {
  if (IS_BROWSER) {
    return {
      runtimeTools: '@module-federation/runtime-tools',
      bundlerRuntime: '@module-federation/webpack-bundler-runtime',
      runtime: '@module-federation/runtime',
    };
  }

  let runtimeToolsPath: string;
  if (options.implementation) {
    runtimeToolsPath = options.implementation;
  } else {
    try {
      runtimeToolsPath = require.resolve('@module-federation/runtime-tools', {
        paths: [compiler.context],
      });
    } catch (e) {
      if ((e as NodeJS.ErrnoException).code === 'MODULE_NOT_FOUND') {
        throw new Error(
          'Module Federation runtime is not installed. Please install it by running:\n\n  npm install @module-federation/runtime-tools\n',
        );
      }
      throw e;
    }
  }
  const bundlerRuntimePath = require.resolve(
    '@module-federation/webpack-bundler-runtime',
    { paths: [runtimeToolsPath] },
  );
  const runtimePath = require.resolve('@module-federation/runtime', {
    paths: [runtimeToolsPath],
  });
  return {
    runtimeTools: runtimeToolsPath,
    bundlerRuntime: bundlerRuntimePath,
    runtime: runtimePath,
  };
}

function getRuntimeVirtualPath(
  options: ModuleFederationPluginOptions,
  compiler: Compiler,
) {
  const name = String(
    options.name ?? compiler.options.output.uniqueName ?? 'default',
  ).replace(/[^\w.-]/g, '_');
  // Keep the entry in compiler.context so relative runtime plugin imports resolve from there.
  return resolve(compiler.context, `.rspack-mf-runtime-${name}.js`);
}

function getDefaultEntryRuntimeRequest(resource: string) {
  return `${MF_RUNTIME_LOADER}!=!${resource}`;
}

function getRealContextPath(context: string): string | undefined {
  if (IS_BROWSER) {
    return undefined;
  }
  try {
    const realContext = realpathSync(context);
    return realContext !== context ? realContext : undefined;
  } catch {
    return undefined;
  }
}

function contextifyRuntimeImport(
  targetPath: string,
  context: string,
  realContext: string | undefined,
  compiler: Compiler,
): string {
  const relative = contextify(context, targetPath, compiler.root);
  if (
    !IS_BROWSER &&
    realContext &&
    !targetPath.includes('!') &&
    relative.startsWith('../')
  ) {
    const fromReal = contextify(realContext, targetPath, compiler.root);
    if (fromReal !== relative) {
      if (!fromReal.startsWith('../')) {
        return fromReal;
      }
      try {
        if (
          realpathSync(resolve(context, fromReal)) === realpathSync(targetPath)
        ) {
          return fromReal;
        }
      } catch {
        // Keep the original path if the candidate cannot be resolved.
      }
    }
  }
  return relative;
}

function getDefaultEntryRuntimeSource(
  paths: RuntimePaths,
  options: ModuleFederationPluginOptions,
  compiler: Compiler,
  entryType: 'virtual' | 'data',
  treeShakingShareFallbacks?: ShareFallback,
  treeShakingShareFallbackVariants?: ShareFallbackVariants,
) {
  const runtimePlugins = getRuntimePlugins(options);
  const remoteInfos = getRemoteInfos(options);
  const runtimePluginImports = [];
  const runtimePluginVars = [];
  const libraryType = options.library?.type || 'var';
  const shouldInitializePublicPath = getSharedOptions(options).some(
    ([, config]) => config.treeShaking,
  );
  // Imports from data: modules resolve from `options.context`, which plugins can
  // change after `compiler.context` is set. The virtual entry stays in `compiler.context`.
  const importContext =
    entryType === 'data'
      ? (compiler.options.context ?? compiler.context)
      : compiler.context;
  const realImportContext = getRealContextPath(importContext);
  const runtimeImport = (request: string) => {
    const relative = contextifyRuntimeImport(
      request,
      importContext,
      realImportContext,
      compiler,
    );
    if (entryType === 'data' || request === relative) return relative;
    // The alias applies to the resource, not to any inline loaders.
    const resourceStart = relative.lastIndexOf('!') + 1;
    const resource = relative.slice(resourceStart);
    if (resource === request.slice(request.lastIndexOf('!') + 1))
      return relative;
    return `${relative.slice(0, resourceStart)}${MF_RUNTIME_CONTEXT}/${resource}`;
  };

  for (let i = 0; i < runtimePlugins.length; i++) {
    const runtimePluginVar = `__module_federation_runtime_plugin_${i}__`;
    const pluginSpec = runtimePlugins[i];
    const pluginPath = Array.isArray(pluginSpec) ? pluginSpec[0] : pluginSpec;
    const pluginParams = Array.isArray(pluginSpec) ? pluginSpec[1] : undefined;

    runtimePluginImports.push(
      `import ${runtimePluginVar} from ${JSON.stringify(runtimeImport(pluginPath))}`,
    );
    const paramsCode =
      pluginParams === undefined ? 'undefined' : JSON.stringify(pluginParams);
    runtimePluginVars.push(
      `{ plugin: ${runtimePluginVar}, params: ${paramsCode} }`,
    );
  }

  const defaultRuntimeSource = IS_BROWSER
    ? MF_RUNTIME_CODE
    : compiler.rspack.Template.getFunctionContent(
        require('./moduleFederationDefaultRuntime.js').default,
      );
  const compilerRuntimeGlobals = createCompilerRuntimeGlobals(compiler.options);
  const runtimeSource = getDefaultRuntimeSource(
    defaultRuntimeSource,
    compiler.options.experiments.runtimeMode === 'rspack'
      ? `new Proxy(function (moduleId) {
  return ${compilerRuntimeGlobals.require}(moduleId);
}, {
  get(_target, key) {
    return ${compilerRuntimeGlobals.requireScope}[key];
  },
  set(_target, key, value) {
    ${compilerRuntimeGlobals.requireScope}[key] = value;
    return true;
  }
})`
      : compilerRuntimeGlobals.require,
  );
  const content = [
    `import __module_federation_bundler_runtime__ from ${JSON.stringify(
      runtimeImport(paths.bundlerRuntime),
    )}`,
    ...runtimePluginImports,
    shouldInitializePublicPath
      ? getPublicPathRuntimeSource(compiler)
      : undefined,
    `const __module_federation_runtime_plugins__ = [${runtimePluginVars.join(
      ', ',
    )}].filter(({ plugin }) => plugin).map(({ plugin, params }) => plugin(params))`,
    `const __module_federation_remote_infos__ = ${JSON.stringify(remoteInfos)}`,
    `const __module_federation_container_name__ = ${JSON.stringify(
      options.name ?? compiler.options.output.uniqueName,
    )}`,
    `const __module_federation_share_strategy__ = ${JSON.stringify(
      options.shareStrategy ?? 'version-first',
    )}`,
    `const __module_federation_share_fallbacks__ = ${JSON.stringify(
      treeShakingShareFallbacks,
    )}`,
    `const __module_federation_share_fallback_variants__ = ${JSON.stringify(
      treeShakingShareFallbackVariants,
    )}`,
    `const __module_federation_library_type__ = ${JSON.stringify(libraryType)}`,
    runtimeSource,
  ].join(';');
  return content;
}

function getDefaultRuntimeSource(source: string, runtimeRequire: string) {
  return source.replace(
    '__module_federation_runtime_require__',
    runtimeRequire,
  );
}

function getPublicPathRuntimeSource(compiler: Compiler) {
  const publicPath = compiler.options.output.publicPath;
  if (typeof publicPath !== 'string' || publicPath === 'auto') {
    return undefined;
  }
  const publicPathRuntimeGlobal = createCompilerRuntimeGlobals().publicPath;
  return `if (typeof ${publicPathRuntimeGlobal} === "undefined") ${publicPathRuntimeGlobal} = ${JSON.stringify(
    publicPath,
  )}`;
}

function getDefaultEntryRuntime(
  paths: RuntimePaths,
  options: ModuleFederationPluginOptions,
  compiler: Compiler,
  treeShakingShareFallbacks?: ShareFallback,
  treeShakingShareFallbackVariants?: ShareFallbackVariants,
) {
  // Keep import requests relative so absolute paths do not become part of the
  // encoded module identifier.
  return `${MF_RUNTIME_LOADER}!=!data:text/javascript,${encodeURIComponent(
    getDefaultEntryRuntimeSource(
      paths,
      options,
      compiler,
      'data',
      treeShakingShareFallbacks,
      treeShakingShareFallbackVariants,
    ),
  )}`;
}
