import { join, posix, relative, resolve } from 'node:path';

import type { Compiler } from '../Compiler';
import type { LibraryOptions, Plugins, RspackOptions } from '../config';
import {
  getFileName,
  type ModuleFederationManifestPluginOptions,
} from '../container/ModuleFederationManifestPlugin';
import type { Logger } from '../logging/Logger';
import type { Stats } from '../Stats';
import { createHash } from '../util/createHash';
import { absoluteToRequest, contextify } from '../util/identifier';
import {
  CollectSharedEntryPlugin,
  type ShareRequestsMap,
} from './CollectSharedEntryPlugin';
import { ConsumeSharedPlugin } from './ConsumeSharedPlugin';
import { SharedContainerPlugin } from './SharedContainerPlugin';
import { SharedUsedExportsOptimizerPlugin } from './SharedUsedExportsOptimizerPlugin';
import {
  normalizeShareScope,
  normalizeSharedOptions,
  type ShareScope,
  type Shared,
  type SharedConfig,
} from './SharePlugin';
import {
  encodeName,
  resolveShareKey,
  resolveShareRequest,
  resolveShareScope,
} from './utils';

const VIRTUAL_ENTRY = './virtual-entry.js';
const VIRTUAL_ENTRY_NAME = 'virtual-entry';
const BUILD_SHARED_FALLBACK_STAGE = 102;

const filterPlugin = (plugin: Plugins[0], excludedPlugins: string[] = []) => {
  if (!plugin) {
    return true;
  }
  const pluginNames = [plugin.name, plugin.constructor?.name];
  return ![
    'TreeShakingSharedPlugin',
    'IndependentSharedPlugin',
    'ModuleFederationPlugin',
    'SharedUsedExportsOptimizerPlugin',
    'HtmlWebpackPlugin',
    'HtmlRspackPlugin',
    'RsbuildHtmlPlugin',
    ...excludedPlugins,
  ].some((excludedPluginName) => pluginNames.includes(excludedPluginName));
};

export interface IndependentSharePluginOptions {
  name: string;
  shared: Shared;
  library?: LibraryOptions;
  outputDir?: string;
  plugins?: Plugins;
  treeShaking?: boolean;
  manifest?: ModuleFederationManifestPluginOptions;
  shareScope?: ShareScope;
  injectTreeShakingUsedExports?: boolean;
  treeShakingSharedExcludePlugins?: string[];
  onBuildAssets?: (
    buildAssets: ShareFallback,
    variants: ShareFallbackVariants,
  ) => void;
}

// { react: [  [ react/19.0.0/index.js , 19.0.0, react_global_name ]  ] }
export type ShareFallback = Record<
  string,
  [string, string, string, { shareScope: ShareScope; layer?: string }?][]
>;

export type ShareFallbackVariant = {
  entry: string;
  version: string;
  globalName: string;
  shareScope: ShareScope;
  layer?: string;
  import: string;
  resource: string;
};

export type ShareFallbackVariants = Record<string, ShareFallbackVariant[]>;

type SharedBuildRequest = {
  // Equivalent configurations share one build, but all remain owners of it.
  configIndices: number[];
  configKey: string;
  shareKey: string;
  shareScope: ShareScope;
  layer?: string;
  issuerLayer?: string;
  configuredRequest: string;
  fallbackImport: string;
  request: string;
  version: string;
  independentShareFileName?: string;
  artifactIdentity?: string;
};

type SharedBuildAsset = SharedBuildRequest & {
  entry: string;
  globalName: string;
};

type SharedFallbackBuild = {
  request: SharedBuildRequest;
  outputDir: string;
  plugin: SharedContainerPlugin;
};

class VirtualEntryPlugin {
  requests: string[];
  collectShared = false;
  constructor(requests: string[], collectShared: boolean) {
    this.requests = requests;
    this.collectShared = collectShared;
  }
  createEntry() {
    const { requests, collectShared } = this;
    const entryContent = requests.reduce<string>((acc, request, index) => {
      const importLine = `import shared_${index} from ${JSON.stringify(request)};\n`;
      // Always mark the import as used to prevent tree-shaking removal
      // Optional console for debugging: reference the variable, not a string
      const logLine = collectShared ? `console.log(shared_${index});\n` : '';
      return acc + importLine + logLine;
    }, '');
    return entryContent;
  }

  static entry() {
    return {
      [VIRTUAL_ENTRY_NAME]: VIRTUAL_ENTRY,
    };
  }

  apply(compiler: Compiler) {
    new compiler.rspack.experiments.VirtualModulesPlugin({
      [VIRTUAL_ENTRY]: this.createEntry(),
    }).apply(compiler);

    compiler.hooks.thisCompilation.tap(
      'RemoveVirtualEntryAsset',
      (compilation) => {
        compilation.hooks.processAssets.tap(
          {
            name: 'RemoveVirtualEntryAsset',
            stage: compiler.rspack.Compilation.PROCESS_ASSETS_STAGE_OPTIMIZE,
          },
          () => {
            try {
              const chunk = compilation.namedChunks.get(VIRTUAL_ENTRY_NAME);

              chunk?.files.forEach((f) => {
                compilation.deleteAsset(f);
              });
            } catch (error) {
              compiler
                .getInfrastructureLogger('VirtualEntryPlugin')
                .error('Failed to remove virtual entry file!', error);
            }
          },
        );
      },
    );
  }
}

const resolveOutputDir = (
  outputDir: string,
  shareName?: string,
  artifactIdentity?: string,
) => {
  if (!shareName) return outputDir;
  const shareOutputDir = join(outputDir, encodeName(shareName));
  return artifactIdentity
    ? join(shareOutputDir, `variant-${artifactIdentity}`)
    : shareOutputDir;
};

const resolvePublicOutputDir = (
  outputDir: string,
  shareName: string,
  artifactIdentity?: string,
) =>
  posix.join(
    outputDir.replaceAll('\\', '/'),
    encodeName(shareName),
    artifactIdentity ? `variant-${artifactIdentity}` : '',
  );

const toShareScopes = (shareScope: ShareScope): string[] =>
  Array.isArray(shareScope) ? shareScope : [shareScope];

const shareScopesEqual = (left: ShareScope, right: ShareScope) => {
  const leftScopes = toShareScopes(left);
  const rightScopes = toShareScopes(right);
  return (
    leftScopes.length === rightScopes.length &&
    leftScopes.every((scope, index) => scope === rightScopes[index])
  );
};

const getBuildSettings = (
  config: SharedConfig,
  request: SharedBuildRequest,
) => ({
  shareScope: request.shareScope,
  eager: !!config.eager,
  singleton: !!config.singleton,
  requiredVersion: config.requiredVersion,
  strictVersion: config.strictVersion,
  packageName: config.packageName,
  treeShakingMode: config.treeShaking?.mode,
  usedExports: config.treeShaking?.usedExports,
  filename:
    request.independentShareFileName || `${request.version}/share-entry.js`,
});

const createArtifactIdentity = (
  request: SharedBuildRequest,
  context: string,
  buildSettings?: ReturnType<typeof getBuildSettings>,
) => {
  const hash = createHash('xxhash64');
  // Keep absolute and relative requests distinct when both resolve to the
  // same file, without hashing the checkout path.
  const requestIdentity = (value: string) => {
    const normalized = contextify(context, value, undefined);
    return normalized === value ? value : { absolute: normalized };
  };
  const resourceIdentity = relative(context, request.request).replaceAll(
    '\\',
    '/',
  );
  if (buildSettings) {
    hash.update(Buffer.from(JSON.stringify(buildSettings)));
  }
  hash.update(
    Buffer.from(
      JSON.stringify([
        requestIdentity(request.configKey),
        request.shareKey,
        toShareScopes(request.shareScope),
        request.layer ?? null,
        request.issuerLayer ?? null,
        requestIdentity(request.configuredRequest),
        requestIdentity(request.fallbackImport),
        resourceIdentity,
        request.version,
      ]),
    ),
  );
  return hash.digest('hex').slice(0, 12);
};

const getShareRequests = (
  shareRequestsMap: ShareRequestsMap,
  shareName: string,
  shareConfig: SharedConfig,
  rootShareScope: ShareScope,
  fallbackImport: string,
) => {
  const configuredShareKey = resolveShareKey(shareConfig.shareKey, shareName);
  const isPrefix = resolveShareRequest(shareConfig.request, shareName).endsWith(
    '/',
  );
  const expectedScope = normalizeShareScope(
    resolveShareScope(shareConfig.shareScope, rootShareScope),
    true,
    'IndependentSharedPlugin',
  );
  const entry = shareRequestsMap[configuredShareKey];
  const entries: [string, ShareRequestsMap[string]][] = isPrefix
    ? Object.entries(shareRequestsMap)
    : entry
      ? [[configuredShareKey, entry]]
      : [];
  return entries.flatMap(([shareKey, entry]) => {
    const prefix = isPrefix && shareKey.startsWith(configuredShareKey);
    if (shareKey !== configuredShareKey && !prefix) return [];
    const requestImport = prefix
      ? fallbackImport + shareKey.slice(configuredShareKey.length)
      : fallbackImport;
    const variants = (entry.variants || [{ ...entry, layer: undefined }])
      .filter(({ shareScope }) => shareScopesEqual(shareScope, expectedScope))
      .map((variant) => ({
        ...variant,
        requests: variant.requestOrigins
          ? variant.requestOrigins
              .filter(
                ([, version, originalImport, versionInferred]) =>
                  originalImport === requestImport &&
                  versionInferred === (shareConfig.version === undefined) &&
                  (shareConfig.version === undefined ||
                    version ===
                      (shareConfig.version === false
                        ? '0'
                        : shareConfig.version)),
              )
              .map(
                ([request, version]) => [request, version] as [string, string],
              )
          : variant.requests,
      }))
      .filter(({ requests }) => requests.length > 0);
    const exact = variants.filter(({ layer }) => layer === shareConfig.layer);
    const selected =
      exact.length > 0 || shareConfig.layer === undefined
        ? exact
        : variants.filter(({ layer }) => layer === undefined);
    const requests = selected.flatMap(({ requests }) => requests);
    return Array.from(
      new Map(
        requests.map(([request, version]) => [
          JSON.stringify([request, version]),
          { request, version, shareKey, fallbackImport: requestImport },
        ]),
      ).values(),
    );
  });
};

export class IndependentSharedPlugin {
  mfName: string;
  shared: Shared;
  library?: LibraryOptions;
  sharedOptions: [string, SharedConfig][];
  outputDir: string;
  plugins: Plugins;
  treeShaking?: boolean;
  manifest?: ModuleFederationManifestPluginOptions;
  shareScope: ShareScope;
  buildAssets: ShareFallback = {};
  private buildAssetRecords: SharedBuildAsset[] = [];
  private buildAssetVariants: ShareFallbackVariants = {};
  injectTreeShakingUsedExports?: boolean;
  treeShakingSharedExcludePlugins?: string[];
  onBuildAssets?: (
    buildAssets: ShareFallback,
    variants: ShareFallbackVariants,
  ) => void;

  name = 'IndependentSharedPlugin';
  constructor(options: IndependentSharePluginOptions) {
    const {
      outputDir,
      plugins,
      treeShaking,
      shared,
      name,
      manifest,
      shareScope,
      injectTreeShakingUsedExports,
      library,
      treeShakingSharedExcludePlugins,
      onBuildAssets,
    } = options;
    this.shared = shared;
    this.mfName = name;
    this.outputDir = outputDir || 'independent-packages';
    this.plugins = plugins || [];
    this.treeShaking = treeShaking;
    this.manifest = manifest;
    this.shareScope = normalizeShareScope(
      shareScope || 'default',
      true,
      this.name,
    );
    this.injectTreeShakingUsedExports = injectTreeShakingUsedExports ?? true;
    this.library = library;
    this.treeShakingSharedExcludePlugins =
      treeShakingSharedExcludePlugins || [];
    this.onBuildAssets = onBuildAssets;
    this.sharedOptions = normalizeSharedOptions(shared);
  }

  apply(compiler: Compiler) {
    const { manifest } = this;
    const collectSharedEntryPlugin = new CollectSharedEntryPlugin({
      sharedOptions: this.sharedOptions,
      shareScope: this.shareScope,
    });

    collectSharedEntryPlugin.apply(compiler);

    compiler.hooks.finishMake.tapPromise(
      {
        name: 'IndependentSharedPlugin',
        stage: BUILD_SHARED_FALLBACK_STAGE,
      },
      async () => {
        const shareRequestsMap = collectSharedEntryPlugin.getData();
        const buildRequests = this.getBuildRequests(
          shareRequestsMap,
          compiler.context,
        );
        const builds = this.prepareFallbackBuilds(
          buildRequests,
          compiler.context,
          compiler.root,
        );
        const logger = compiler.getInfrastructureLogger(this.name);
        logger.log('Start building shared fallback resources ...');
        await Promise.all(
          builds.map((build) =>
            this.createIndependentCompiler(compiler, logger, build),
          ),
        );
        logger.log('All shared fallback have been compiled successfully!');
        this.onBuildAssets?.(this.buildAssets, this.buildAssetVariants);
      },
    );

    // inject buildAssets to stats
    if (manifest) {
      compiler.hooks.compilation.tap(
        'IndependentSharedPlugin',
        (compilation) => {
          compilation.hooks.processAssets.tap(
            {
              name: 'injectBuildAssets',
              stage: (compilation.constructor as any)
                .PROCESS_ASSETS_STAGE_OPTIMIZE_TRANSFER,
            },
            () => {
              const { statsFileName, manifestFileName } = getFileName(manifest);
              const injectBuildAssetsIntoStatsOrManifest = (
                filename: string,
              ) => {
                const stats = compilation.getAsset(filename);
                if (!stats) {
                  return;
                }
                const statsContent = JSON.parse(
                  stats.source.source().toString(),
                ) as {
                  shared: {
                    name: string;
                    version: string;
                    layer?: string;
                    shareScope?: ShareScope;
                    fallback?: string;
                    fallbackName?: string;
                  }[];
                };

                statsContent.shared.forEach((targetShared) => {
                  const scope = targetShared.shareScope ?? 'default';
                  const identityCandidates = this.buildAssetRecords.filter(
                    ({ shareKey, version, layer }) =>
                      shareKey === targetShared.name &&
                      version === targetShared.version &&
                      layer === targetShared.layer,
                  );
                  const exactCandidates = identityCandidates.filter(
                    ({ shareScope }) =>
                      Array.isArray(shareScope) === Array.isArray(scope) &&
                      shareScopesEqual(shareScope, scope),
                  );
                  // Scope normalization is only a compatibility fallback. Do not
                  // collapse scalar and array identities, or guess between builds.
                  const candidates = exactCandidates.length
                    ? exactCandidates
                    : identityCandidates.filter(({ shareScope }) =>
                        shareScopesEqual(shareScope, scope),
                      );
                  if (candidates.length === 1) {
                    targetShared.fallback = candidates[0].entry;
                    targetShared.fallbackName = candidates[0].globalName;
                  }
                });

                compilation.updateAsset(
                  filename,
                  new compiler.rspack.sources.RawSource(
                    JSON.stringify(statsContent),
                  ),
                );
              };

              injectBuildAssetsIntoStatsOrManifest(statsFileName);
              injectBuildAssetsIntoStatsOrManifest(manifestFileName);
            },
          );
        },
      );
    }
  }

  private getBuildRequests(
    shareRequestsMap: ShareRequestsMap,
    context: string,
  ) {
    const buildRequests: SharedBuildRequest[] = [];

    this.sharedOptions.forEach(([configKey, shareConfig], configIndex) => {
      if (!shareConfig.treeShaking || shareConfig.import === false) return;
      const shareScope = normalizeShareScope(
        resolveShareScope(shareConfig.shareScope, this.shareScope),
        true,
        this.name,
      );
      const configuredRequest = resolveShareRequest(
        shareConfig.request,
        configKey,
      );
      const fallbackImport =
        typeof shareConfig.import === 'string'
          ? shareConfig.import
          : configuredRequest;
      const requests = getShareRequests(
        shareRequestsMap,
        configKey,
        shareConfig,
        this.shareScope,
        fallbackImport,
      );

      requests.forEach(({ request, version, shareKey, fallbackImport }) => {
        buildRequests.push({
          configIndices: [configIndex],
          configKey,
          shareKey,
          shareScope,
          layer: shareConfig.layer,
          issuerLayer: shareConfig.issuerLayer,
          configuredRequest,
          fallbackImport,
          request,
          version,
          independentShareFileName: shareConfig.treeShaking?.filename,
        });
      });
    });

    const resolvedRequests = new Map<string, SharedBuildRequest>();
    for (const request of buildRequests) {
      const buildSettings = getBuildSettings(
        this.sharedOptions[request.configIndices[0]][1],
        request,
      );
      const key = JSON.stringify({
        ...request,
        configIndices: undefined,
        independentShareFileName: buildSettings.filename,
        buildSettings,
      });
      const existing = resolvedRequests.get(key);
      if (existing) {
        existing.configIndices.push(...request.configIndices);
      } else {
        resolvedRequests.set(key, request);
      }
    }
    const uniqueBuildRequests = Array.from(resolvedRequests.values());
    const emittedPath = (request: SharedBuildRequest) =>
      JSON.stringify([
        resolvePublicOutputDir(this.outputDir, request.shareKey),
        (
          request.independentShareFileName ||
          `${request.version}/share-entry.js`
        ).replaceAll('\\', '/'),
      ]);
    const emittedGlobal = (request: SharedBuildRequest) =>
      encodeName(
        `${this.mfName}_${this.treeShaking ? 't' : 'f'}`,
        request.shareKey,
        request.version,
      );
    const pathCounts = new Map<string, number>();
    const globalCounts = new Map<string, number>();
    for (const request of uniqueBuildRequests) {
      const path = emittedPath(request);
      const global = emittedGlobal(request);
      pathCounts.set(path, (pathCounts.get(path) || 0) + 1);
      globalCounts.set(global, (globalCounts.get(global) || 0) + 1);
    }
    const artifactCounts = new Map<string, number>();
    for (const request of uniqueBuildRequests) {
      if (
        request.layer !== undefined ||
        pathCounts.get(emittedPath(request))! > 1 ||
        globalCounts.get(emittedGlobal(request))! > 1
      ) {
        request.artifactIdentity = createArtifactIdentity(request, context);
        artifactCounts.set(
          request.artifactIdentity,
          (artifactCounts.get(request.artifactIdentity) || 0) + 1,
        );
      }
    }
    for (const request of uniqueBuildRequests) {
      if (
        request.artifactIdentity &&
        artifactCounts.get(request.artifactIdentity)! > 1
      ) {
        // Keep existing identities unless build settings also need disambiguation.
        request.artifactIdentity = createArtifactIdentity(
          request,
          context,
          getBuildSettings(
            this.sharedOptions[request.configIndices[0]][1],
            request,
          ),
        );
      }
    }

    return uniqueBuildRequests;
  }

  private prepareFallbackBuilds(
    buildRequests: SharedBuildRequest[],
    context: string,
    associatedObjectForCache?: object,
  ) {
    const { outputDir } = this;
    const buildAssets: ShareFallback = {};
    const buildAssetRecords: SharedBuildAsset[] = [];
    const buildAssetVariants: ShareFallbackVariants = {};
    const builds: SharedFallbackBuild[] = [];

    buildRequests.forEach((request) => {
      const sharedContainerPlugin = this.createSharedContainerPlugin(request);
      const [shareFileName, globalName, sharedVersion] =
        sharedContainerPlugin.getData();
      if (typeof shareFileName !== 'string') return;
      const entry = posix.join(
        resolvePublicOutputDir(
          outputDir,
          request.shareKey,
          request.artifactIdentity,
        ),
        shareFileName.replaceAll('\\', '/'),
      );
      buildAssets[request.configKey] ||= [];
      buildAssets[request.configKey].push([entry, sharedVersion, globalName]);
      buildAssetVariants[request.shareKey] ||= [];
      buildAssetVariants[request.shareKey].push({
        entry,
        version: sharedVersion,
        globalName,
        shareScope: request.shareScope,
        layer: request.layer,
        import: request.fallbackImport
          ? contextify(
              context,
              request.fallbackImport,
              associatedObjectForCache,
            )
          : request.fallbackImport,
        resource: absoluteToRequest(context, request.request),
      });
      buildAssetRecords.push({ ...request, entry, globalName });
      builds.push({
        request,
        outputDir: resolveOutputDir(
          outputDir,
          request.shareKey,
          request.artifactIdentity,
        ),
        plugin: sharedContainerPlugin,
      });
    });

    this.buildAssets = buildAssets;
    this.buildAssetRecords = buildAssetRecords;
    this.buildAssetVariants = buildAssetVariants;
    return builds;
  }

  private createSharedContainerPlugin(request: SharedBuildRequest) {
    return new SharedContainerPlugin({
      mfName: `${this.mfName}_${this.treeShaking ? 't' : 'f'}`,
      library: this.library,
      shareName: request.shareKey,
      shareKey: request.shareKey,
      shareScope: request.shareScope,
      layer: request.layer,
      version: request.version,
      request: request.request,
      independentShareFileName: request.independentShareFileName,
      artifactIdentity: request.artifactIdentity,
    });
  }

  private async createIndependentCompiler(
    parentCompiler: Compiler,
    logger: Logger,
    {
      request: currentShare,
      outputDir,
      plugin: sharedContainerPlugin,
    }: SharedFallbackBuild,
  ) {
    const {
      plugins,
      sharedOptions,
      treeShaking,
      treeShakingSharedExcludePlugins,
    } = this;

    const parentConfig = parentCompiler.options;

    const finalPlugins = [];
    const rspack = parentCompiler.rspack;
    (parentConfig.plugins || []).forEach((plugin) => {
      if (
        plugin !== undefined &&
        typeof plugin !== 'string' &&
        filterPlugin(plugin, treeShakingSharedExcludePlugins)
      ) {
        finalPlugins.push(plugin);
      }
    });
    plugins.forEach((plugin) => {
      finalPlugins.push(plugin);
    });
    finalPlugins.push(sharedContainerPlugin);

    finalPlugins.push(
      new ConsumeSharedPlugin({
        consumes: sharedOptions
          .filter((_, index) => !currentShare.configIndices.includes(index))
          .map(([key, options]) => ({
            [key]: {
              import: false,
              shareKey: resolveShareKey(options.shareKey, key),
              shareScope: options.shareScope,
              requiredVersion: options.requiredVersion,
              strictVersion: options.strictVersion,
              singleton: options.singleton,
              packageName: options.packageName,
              eager: options.eager,
              issuerLayer: options.issuerLayer,
              layer: options.layer,
              request: resolveShareRequest(options.request, key),
            },
          })),
        shareScope: this.shareScope,
        enhanced: true,
      }),
    );

    if (treeShaking) {
      finalPlugins.push(
        new SharedUsedExportsOptimizerPlugin(
          sharedOptions.map<[string, SharedConfig]>(([key, options], index) => [
            key,
            currentShare.configIndices.includes(index)
              ? {
                  ...options,
                  request: currentShare.request,
                  shareKey: currentShare.shareKey,
                }
              : options,
          ]),
          this.injectTreeShakingUsedExports,
          undefined,
          this.shareScope,
        ),
      );
    }
    finalPlugins.push(
      // Other shared dependencies are discovered from this fallback's imports,
      // with their actual issuer layer, not from an unlayered synthetic issuer.
      new VirtualEntryPlugin([currentShare.request], false),
    );
    const fullOutputDir = resolve(parentCompiler.outputPath, outputDir);
    const compilerConfig: RspackOptions = {
      ...parentConfig,
      // Fallback compilers run concurrently and must not write to the parent's cache database.
      cache: { type: 'memory' },
      name: parentConfig.name || 'mf-shared-compiler',
      module: {
        ...parentConfig.module,
        rules: [
          {
            test: /virtual-entry\.js$/,
            layer: currentShare.layer,
            type: 'javascript/auto',
            resolve: { fullySpecified: false },
            use: {
              loader: 'builtin:swc-loader',
            },
          },
          ...(parentConfig.module?.rules || []),
        ],
      },
      mode: parentConfig.mode || 'development',

      entry: VirtualEntryPlugin.entry,

      output: {
        path: fullOutputDir,
        clean: false,
        publicPath: parentConfig.output?.publicPath || 'auto',
      },

      plugins: finalPlugins,

      optimization: {
        ...parentConfig.optimization,
        splitChunks: false,
      },
    };

    const compiler = rspack.rspack(compilerConfig);

    compiler.inputFileSystem = parentCompiler.inputFileSystem;
    compiler.outputFileSystem =
      parentCompiler.__internal__outputFileSystemOverride;
    compiler.intermediateFileSystem = parentCompiler.intermediateFileSystem;

    const [error, stats] = await new Promise<[Error | null, Stats?]>(
      (resolve) => {
        compiler.run((error, stats) => resolve([error, stats]));
      },
    );
    if (error || stats?.hasErrors()) {
      const message = `${currentShare.shareKey} Compile failed`;
      logger.error(
        `${message}:`,
        error || stats?.toString({ all: false, errors: true }),
      );
      throw error || new Error(message);
    }
    logger.log(`${currentShare.shareKey} Compile success`);
  }
}
