/**
 * The following code is modified based on
 * https://github.com/webpack/webpack/tree/4b4ca3bb53f36a5b8fc6bc1bd976ed7af161bd80/lib/stats
 *
 * MIT Licensed
 * Author Tobias Koppers @sokra
 * Copyright (c) JS Foundation and other contributors
 * https://github.com/webpack/webpack/blob/main/LICENSE
 */
import * as util from 'node:util';

import type {
  JsOriginRecord,
  JsStatsAssetInfo,
  JsStatsError,
  JsStatsReasonTable,
  ModuleSnapshot,
} from '@rspack/binding';
import type {
  Compilation,
  LogEntry,
  NormalizedStatsOptions,
} from '../Compilation';
import type { Compiler } from '../Compiler';
import type { StatsOptions } from '../config';
import {
  getLogTypeBitFlag,
  getLogTypesBitFlag,
  LogType,
  type LogTypeEnum,
} from '../logging/Logger';
import { DeadlockRiskError } from '../RspackError';
import {
  compareIds as _compareIds,
  type Comparator,
  compareNumbers,
  compareSelect,
  concatComparators,
} from '../util/comparators';
import { makePathsRelative, parseResource } from '../util/identifier';
import { type GroupConfig, smartGrouping } from '../util/smartGrouping';
import {
  type KnownStatsFactoryContext,
  STATS_MODULE_LIST,
  STATS_MODULE_ROW,
  type StatsFactory,
  type StatsFactoryContext,
} from './StatsFactory';
import { getStatsModuleTable } from './StatsModuleTable';
import {
  getReasonModuleFields,
  getReasonOriginChunkCount,
  isReasonActive,
} from './StatsReasonTable';
import type {
  KnownStatsAsset,
  KnownStatsLoggingEntry,
  KnownStatsModule,
  PreprocessedAsset,
  SimpleExtractors,
  StatsAsset,
  StatsChunk,
  StatsChunkOrigin,
  StatsCompilation,
  StatsError,
  StatsModule,
  StatsModuleReason,
  StatsModuleTraceItem,
} from './statsFactoryUtils';
import {
  assetGroup,
  countWithChildren,
  errorsSpaceLimit,
  iterateConfig,
  mergeToObject,
  moduleGroup,
  sortByField,
  spaceLimited,
} from './statsFactoryUtils';

const compareIds = _compareIds as <T>(a: T, b: T) => -1 | 0 | 1;
const GROUP_EXTENSION_REGEXP = /(\.[^.]+?)(?:\?|(?: \+ \d+ modules?)?$)/;
const GROUP_PATH_REGEXP = /(.+)[/\\][^/\\]+?(?:\?|(?: \+ \d+ modules?)?$)/;

export const SHARED_ITEM_NAMES = {
  'compilation.children[]': 'compilation',
  'compilation.modules[]': 'module',
  'compilation.entrypoints[]': 'chunkGroup',
  'compilation.namedChunkGroups[]': 'chunkGroup',
  'compilation.errors[]': 'error',
  'chunk.modules[]': 'module',
  'chunk.origins[]': 'chunkOrigin',
  'compilation.chunks[]': 'chunk',
  'compilation.assets[]': 'asset',
  'asset.related[]': 'asset',
  'module.issuerPath[]': 'moduleIssuer',
  'module.reasons[]': 'moduleReason',
  'module.modules[]': 'module',
  'module.children[]': 'module',
};

const ITEM_NAMES: Record<string, string> = {
  ...SHARED_ITEM_NAMES,
  'compilation.warnings[]': 'warning',
  'chunk.rootModules[]': 'module',
  'moduleTrace[]': 'moduleTraceItem',
};

const MERGER: Record<
  string,
  (
    items: {
      [key: string]: any;
      name: string;
    }[],
  ) => any
> = {
  'compilation.entrypoints': mergeToObject,
  'compilation.namedChunkGroups': mergeToObject,
};

const ASSETS_GROUPERS: Record<
  string,
  (
    // use any type aligned with https://github.com/webpack/webpack/blob/4b4ca3bb53f36a5b8fc6bc1bd976ed7af161bd80/lib/stats/StatsFactory.js#L18
    groupConfigs: GroupConfig<KnownStatsAsset, any>[],
    context: KnownStatsFactoryContext,
    options: NormalizedStatsOptions,
  ) => void
> = {
  _: (groupConfigs, _context, options) => {
    const groupByFlag = (name: keyof KnownStatsAsset, exclude?: boolean) => {
      groupConfigs.push({
        getKeys: (asset: KnownStatsAsset) => {
          return asset[name] ? ['1'] : undefined;
        },
        getOptions: () => {
          return {
            groupChildren: !exclude,
            force: exclude,
          };
        },
        createGroup: (
          key: string,
          children: KnownStatsAsset[],
          assets: KnownStatsAsset[],
        ) => {
          return exclude
            ? {
                type: 'assets by status',
                [name]: !!key,
                filteredChildren: assets.length,
                ...assetGroup(children),
              }
            : {
                type: 'assets by status',
                [name]: !!key,
                children,
                ...assetGroup(children),
              };
        },
      });
    };
    const {
      groupAssetsByEmitStatus,
      groupAssetsByPath,
      groupAssetsByExtension,
    } = options;
    if (groupAssetsByEmitStatus) {
      groupByFlag('emitted');
      // groupByFlag("comparedForEmit");
      // groupByFlag("isOverSizeLimit");
    }
    if (groupAssetsByEmitStatus || !options.cachedAssets) {
      groupByFlag('cached', !options.cachedAssets);
    }
    if (groupAssetsByPath || groupAssetsByExtension) {
      groupConfigs.push({
        getKeys: (asset) => {
          const extensionMatch =
            groupAssetsByExtension && GROUP_EXTENSION_REGEXP.exec(asset.name);
          const extension = extensionMatch ? extensionMatch[1] : '';
          const pathMatch =
            groupAssetsByPath && GROUP_PATH_REGEXP.exec(asset.name);
          const path = pathMatch ? pathMatch[1].split(/[/\\]/) : [];
          const keys = [];
          if (groupAssetsByPath) {
            keys.push('.');
            if (extension)
              keys.push(
                path.length
                  ? `${path.join('/')}/*${extension}`
                  : `*${extension}`,
              );
            while (path.length > 0) {
              keys.push(`${path.join('/')}/`);
              path.pop();
            }
          } else {
            if (extension) keys.push(`*${extension}`);
          }
          return keys;
        },
        createGroup: (key: string, children: KnownStatsAsset[]) => {
          return {
            type: groupAssetsByPath ? 'assets by path' : 'assets by extension',
            name: key,
            children,
            ...assetGroup(children),
          };
        },
      });
    }
  },
  groupAssetsByInfo: (groupConfigs) => {
    const groupByAssetInfoFlag = (name: keyof JsStatsAssetInfo) => {
      groupConfigs.push({
        getKeys: (asset) => {
          return asset.info?.[name] ? ['1'] : undefined;
        },
        createGroup: (key: string, children: KnownStatsAsset[]) => {
          return {
            type: 'assets by info',
            info: {
              [name]: !!key,
            },
            children,
            ...assetGroup(children),
          };
        },
      });
    };
    groupByAssetInfoFlag('immutable');
    groupByAssetInfoFlag('development');
    groupByAssetInfoFlag('hotModuleReplacement');
  },
  groupAssetsByChunk: (groupConfigs) => {
    const groupByNames = (
      name: keyof Pick<
        KnownStatsAsset,
        | 'chunkNames'
        | 'chunkIdHints'
        | 'auxiliaryChunkNames'
        | 'auxiliaryChunkIdHints'
      >,
    ) => {
      groupConfigs.push({
        getKeys: (asset) => {
          return asset[name];
        },
        createGroup: (key: string, children: KnownStatsAsset[]) => {
          return {
            type: 'assets by chunk',
            [name]: [key],
            children,
            ...assetGroup(children),
          };
        },
      });
    };
    groupByNames('chunkNames');
    groupByNames('auxiliaryChunkNames');
    groupByNames('chunkIdHints');
    groupByNames('auxiliaryChunkIdHints');
  },
  excludeAssets: (groupConfigs, _context, { excludeAssets }) => {
    groupConfigs.push({
      getKeys: (asset) => {
        const ident = asset.name;
        const excluded = excludeAssets.some((fn) => fn(ident, asset));
        if (excluded) return ['excluded'];
      },
      getOptions: () => ({
        groupChildren: false,
        force: true,
      }),
      createGroup: (
        _key: string,
        children: KnownStatsAsset[],
        assets: KnownStatsAsset[],
      ) => ({
        type: 'hidden assets',
        filteredChildren: assets.length,
        ...assetGroup(children),
      }),
    });
  },
};

const MODULES_GROUPERS = (
  type: 'module' | 'chunk' | 'root-of-chunk' | 'nested',
): Record<
  string,
  (
    groupConfigs: GroupConfig<KnownStatsModule, any>[],
    context: KnownStatsFactoryContext,
    options: NormalizedStatsOptions,
  ) => void
> => ({
  _: (groupConfigs, _context, options) => {
    const groupByFlag = (name: string, type: unknown, exclude?: boolean) => {
      groupConfigs.push({
        getKeys: (module) => {
          return module[name] ? ['1'] : undefined;
        },
        getOptions: () => {
          return {
            groupChildren: !exclude,
            force: exclude,
          };
        },
        createGroup: (
          key: string,
          children: KnownStatsModule[],
          modules: KnownStatsModule[],
        ) => {
          return {
            type,
            [name]: !!key,
            ...(exclude ? { filteredChildren: modules.length } : { children }),
            ...moduleGroup(children),
          };
        },
      });
    };
    const {
      groupModulesByCacheStatus,
      groupModulesByAttributes,
      groupModulesByType,
      groupModulesByPath,
      groupModulesByLayer,
      groupModulesByExtension,
    } = options;
    if (groupModulesByAttributes) {
      groupByFlag('errors', 'modules with errors');
      groupByFlag('warnings', 'modules with warnings');
      groupByFlag('assets', 'modules with assets');
      groupByFlag('optional', 'optional modules');
    }
    if (groupModulesByCacheStatus) {
      groupByFlag('cacheable', 'cacheable modules');
      groupByFlag('built', 'built modules');
      groupByFlag('codeGenerated', 'code generated modules');
    }
    if (groupModulesByCacheStatus || !options.cachedModules) {
      groupByFlag('cached', 'cached modules', !options.cachedModules);
    }
    if (groupModulesByAttributes || !options.orphanModules) {
      groupByFlag('orphan', 'orphan modules', !options.orphanModules);
    }
    if (groupModulesByAttributes || !options.dependentModules) {
      groupByFlag('dependent', 'dependent modules', !options.dependentModules);
    }
    if (groupModulesByType || !options.runtimeModules) {
      groupConfigs.push({
        getKeys: (module: KnownStatsModule) => {
          const moduleType = module.moduleType;
          if (!moduleType) return;
          if (groupModulesByType) {
            return [moduleType.split('/', 1)[0]];
          }
          if (moduleType === 'runtime') {
            return ['runtime'];
          }
        },
        getOptions: (key) => {
          const exclude = key === 'runtime' && !options.runtimeModules;
          return {
            groupChildren: !exclude,
            force: exclude,
          };
        },
        createGroup: (key, children: KnownStatsModule[], modules) => {
          const exclude = key === 'runtime' && !options.runtimeModules;
          return {
            type: `${key} modules`,
            moduleType: key,
            ...(exclude ? { filteredChildren: modules.length } : { children }),
            ...moduleGroup(children),
          };
        },
      });
    }
    if (groupModulesByLayer) {
      groupConfigs.push({
        getKeys: (module) => /** @type {string[]} */ [module.layer],
        createGroup: (key, children, _modules) => ({
          type: 'modules by layer',
          layer: key,
          children,
          ...moduleGroup(children),
        }),
      });
    }

    if (groupModulesByPath || groupModulesByExtension) {
      groupConfigs.push({
        getKeys: (module) => {
          if (!module.name) return;
          const resource = parseResource(
            module.name.slice(module.name.lastIndexOf('!') + 1),
          ).path;
          const dataUrl = /^data:[^,;]+/.exec(resource);
          if (dataUrl) return [dataUrl[0]];
          const extensionMatch =
            groupModulesByExtension && GROUP_EXTENSION_REGEXP.exec(resource);
          const extension = extensionMatch ? extensionMatch[1] : '';
          const pathMatch =
            groupModulesByPath && GROUP_PATH_REGEXP.exec(resource);
          const path = pathMatch ? pathMatch[1].split(/[/\\]/) : [];
          const keys = [];
          if (groupModulesByPath) {
            if (extension)
              keys.push(
                path.length
                  ? `${path.join('/')}/*${extension}`
                  : `*${extension}`,
              );
            while (path.length > 0) {
              keys.push(`${path.join('/')}/`);
              path.pop();
            }
          } else {
            if (extension) keys.push(`*${extension}`);
          }
          return keys;
        },
        createGroup: (
          key: string,
          children: KnownStatsModule[],
          _modules: KnownStatsModule[],
        ) => {
          const isDataUrl = key.startsWith('data:');
          return {
            type: isDataUrl
              ? 'modules by mime type'
              : groupModulesByPath
                ? 'modules by path'
                : 'modules by extension',
            name: isDataUrl ? key.slice(/* 'data:'.length */ 5) : key,
            children,
            ...moduleGroup(children),
          };
        },
      });
    }
  },
  excludeModules: (groupConfigs, _context, { excludeModules }) => {
    groupConfigs.push({
      getKeys: (module) => {
        const name = module.name;
        if (name) {
          const excluded = excludeModules.some((fn) => fn(name, module, type));
          if (excluded) return ['1'];
        }
      },
      getOptions: () => ({
        groupChildren: false,
        force: true,
      }),

      createGroup: (
        _key: string,
        children: KnownStatsModule[],
        _modules: KnownStatsModule[],
      ) => ({
        type: 'hidden modules',
        filteredChildren: children.length,
        ...moduleGroup(children),
      }),
    });
  },
});

const RESULT_GROUPERS: Record<
  string,
  Record<
    string,
    (
      groupConfigs: GroupConfig<KnownStatsModule | KnownStatsAsset, any>[],
      context: KnownStatsFactoryContext,
      options: NormalizedStatsOptions,
    ) => void
  >
> = {
  'compilation.assets': ASSETS_GROUPERS,
  'asset.related': ASSETS_GROUPERS,
  'compilation.modules': MODULES_GROUPERS('module'),
  'chunk.modules': MODULES_GROUPERS('chunk'),
  'chunk.rootModules': MODULES_GROUPERS('root-of-chunk'),
  'module.modules': MODULES_GROUPERS('nested'),
};

const ASSET_SORTERS = {
  assetsSort: (
    comparators: Function[],
    _context: KnownStatsFactoryContext,
    { assetsSort }: NormalizedStatsOptions,
  ) => {
    comparators.push(sortByField(assetsSort));
  },
  _: (comparators: Function[]) => {
    comparators.push(compareSelect((a: StatsAsset) => a.name, compareIds));
  },
};

const RESULT_SORTERS: Record<
  string,
  Record<
    string,
    (
      comparators: Function[],
      context: KnownStatsFactoryContext,
      options: NormalizedStatsOptions,
    ) => void
  >
> = {
  'compilation.chunks': {
    chunksSort: (comparators, _context, { chunksSort }) => {
      comparators.push(sortByField(chunksSort));
    },
  },
  'compilation.modules': {
    modulesSort: (comparators, _context, { modulesSort }) => {
      comparators.push(sortByField(modulesSort));
    },
  },
  'chunk.modules': {
    chunkModulesSort: (comparators, _context, { chunkModulesSort }) => {
      comparators.push(sortByField(chunkModulesSort));
    },
  },
  'module.modules': {
    nestedModulesSort: (comparators, _context, { nestedModulesSort }) => {
      comparators.push(sortByField(nestedModulesSort));
    },
  },
  'compilation.assets': ASSET_SORTERS,
  'asset.related': ASSET_SORTERS,
};

const MODULES_SORTER: Record<
  string,
  (comparators: Function[], context: KnownStatsFactoryContext) => void
> = {
  _: (comparators) => {
    comparators.push(
      compareSelect(
        (module: ModuleSnapshot) => module.depth,
        compareNumbers as Comparator,
      ),
      compareSelect(
        (module: ModuleSnapshot) => module.preOrderIndex,
        compareNumbers as Comparator,
      ),
      compareSelect(
        (module: ModuleSnapshot) => module.identifier,
        compareIds as Comparator,
      ),
    );
  },
};

const SORTERS: Record<
  string,
  Record<
    string,
    (comparators: Function[], context: KnownStatsFactoryContext) => void
  >
> = {
  'compilation.chunks': {
    _: (comparators) => {
      comparators.push(
        compareSelect(
          (c: StatsChunk) => (c.id === undefined ? undefined : String(c.id)),
          compareIds,
        ),
      );
    },
  },
  'compilation.modules': MODULES_SORTER,
  'chunk.rootModules': MODULES_SORTER,
  'chunk.modules': MODULES_SORTER,
  'module.modules': MODULES_SORTER,
  'module.reasons': {
    _: (comparators) => {
      comparators.push(
        compareSelect((x: StatsModuleReason) => x.moduleIdentifier, compareIds),
      );
      comparators.push(
        compareSelect(
          (x: StatsModuleReason) => x.resolvedModuleIdentifier,
          compareIds,
        ),
      );
      comparators.push(
        compareSelect(
          (x: StatsModuleReason) => x.dependency,
          compareSelect((x: StatsModuleReason) => x.type, compareIds),
          // concatComparators(
          // 	compareSelect(
          // 		/**
          // 		 * @param {Dependency} x dependency
          // 		 * @returns {DependencyLocation} location
          // 		 */
          // 		x => x.loc,
          // 		compareLocations
          // 	),
          // 	compareSelect(x => x.type, compareIds)
          // )
        ),
      );
    },
  },
  'chunk.origins': {
    _: (comparators) => {
      comparators.push(
        compareSelect(
          (origin: StatsChunkOrigin) => origin.moduleId,
          compareIds,
        ),
        compareSelect((origin: JsOriginRecord) => origin.loc, compareIds),
        compareSelect((origin: JsOriginRecord) => origin.request, compareIds),
      );
    },
  },
};

const EXTRACT_ERROR: Record<
  string,
  (
    object: StatsError,
    error: JsStatsError,
    context: KnownStatsFactoryContext,
    options: StatsOptions,
    factory: Pick<StatsFactory, 'create'>,
  ) => void
> = {
  _: (object, error, _context, options) => {
    object.message =
      options.colors === false
        ? util.stripVTControlCharacters(error.message)
        : error.message;
    // `error.code` is rspack-specific
    if (error.code) {
      object.code = error.code;
    }
    if (error.chunkName) {
      object.chunkName = error.chunkName;
    }
    if (error.chunkEntry) {
      object.chunkEntry = error.chunkEntry;
    }
    if (error.chunkInitial) {
      object.chunkInitial = error.chunkInitial;
    }
    if (error.file) {
      object.file = error.file;
    }
    if (error.module) {
      object.moduleIdentifier = error.module.identifier;
      object.moduleName = error.module.name;
    }
    if (error.loc) {
      object.loc = error.loc;
    }
  },
  ids: (object, error) => {
    if (error.chunkId) {
      object.chunkId = error.chunkId;
    }
    if (error.module) {
      object.moduleId = error.module.id;
    }
  },
  moduleTrace: (object, error, context, _, factory) => {
    const { type } = context;
    object.moduleTrace = factory.create(
      `${type}.moduleTrace`,
      error.moduleTrace,
      context,
    ) as StatsModuleTraceItem[];
  },
  errorDetails: (object, error) => {
    object.details = error.details;
  },
  errorStack: (object, error) => {
    object.stack = error.stack;
  },
};

const MODULE_REASON_EXTRACTORS = {
  _: (object, reason) => {
    if (reason.module) {
      object.moduleIdentifier = reason.module.identifier;
      object.moduleName = reason.module.name;
    }
    object.type = reason.type;
    object.userRequest = reason.userRequest;
    if (reason.resolvedModule) {
      object.resolvedModuleIdentifier = reason.resolvedModule.identifier;
      object.resolvedModule = reason.resolvedModule.name;
    }
    object.explanation = reason.explanation;
    object.active = reason.active;
    object.loc = reason.loc;
  },
  ids: (object, reason) => {
    object.moduleId = reason.module ? reason.module.id : null;
    object.resolvedModuleId = reason.resolvedModule
      ? reason.resolvedModule.id
      : null;
  },
} satisfies SimpleExtractors['moduleReason'];

function extractPackedModuleReasons(
  object: StatsModule,
  table: JsStatsReasonTable,
  viewId: number,
  max: number,
  includeIds: boolean,
  includeOrphans: boolean,
): void {
  const {
    activeWords,
    explanationIds,
    listOffsets,
    locIds,
    originIds,
    requestIds,
    resolvedOriginIds,
    strings,
    typeIds,
    viewActivity,
    viewListIds,
    viewOrder,
  } = table;
  const view = viewId - 1;
  const list = viewListIds[view];
  const activity = viewActivity[view];
  const order = viewOrder?.[view];
  const start = viewId === 0 ? 0 : listOffsets[list];
  const end = viewId === 0 ? 0 : listOffsets[list + 1];
  let count = end - start;
  if (!includeOrphans) {
    for (let i = start; i < end; i++) {
      if (getReasonOriginChunkCount(table, originIds[i]) === 0) count--;
    }
  }
  // The reasons are flat. Reserve the last line for the number of omitted items.
  if (max < 1) {
    object.reasons = undefined;
    object.filteredReasons = count;
    return;
  }
  const length = count <= max ? count : max - 1;
  const reasons = new Array<StatsModuleReason>(length);
  const { identifiers, names, ids } = getReasonModuleFields(table);
  for (let i = 0, written = 0; written < length; i++) {
    const position = order ? table.order![order - 1 + i] : i;
    const row = start + position;
    const originId = originIds[row];
    if (!includeOrphans && getReasonOriginChunkCount(table, originId) === 0)
      continue;
    const resolvedId = resolvedOriginIds[row];
    const typeIndex = typeIds[row];
    const requestIndex = requestIds[row];
    const explanationIndex = explanationIds[row];
    const locIndex = locIds[row];
    const type = typeIndex ? strings[typeIndex - 1] : undefined;
    const userRequest = requestIndex ? strings[requestIndex - 1] : undefined;
    const explanation = explanationIndex
      ? strings[explanationIndex - 1]
      : undefined;
    const loc = locIndex ? strings[locIndex - 1] : undefined;
    const active = isReasonActive(activeWords, activity, position);
    let reason: StatsModuleReason;
    if (originId && resolvedId) {
      reason = {
        moduleIdentifier: identifiers[originId],
        moduleName: names[originId],
        type,
        userRequest,
        resolvedModuleIdentifier: identifiers[resolvedId],
        resolvedModule: names[resolvedId],
        explanation,
        active,
        loc,
      };
    } else {
      reason = {} as StatsModuleReason;
      if (originId) {
        reason.moduleIdentifier = identifiers[originId];
        reason.moduleName = names[originId];
      }
      reason.type = type;
      reason.userRequest = userRequest;
      if (resolvedId) {
        reason.resolvedModuleIdentifier = identifiers[resolvedId];
        reason.resolvedModule = names[resolvedId];
      }
      reason.explanation = explanation;
      reason.active = active;
      reason.loc = loc;
    }
    if (includeIds) {
      reason.moduleId = originId ? ids[originId] : null;
      reason.resolvedModuleId = resolvedId ? ids[resolvedId] : null;
    }
    reasons[written++] = reason;
  }
  object.reasons = reasons;
  object.filteredReasons = count > length ? count - length : undefined;
}

const SIMPLE_EXTRACTORS: SimpleExtractors = {
  compilation: {
    _: (
      object,
      compilation,
      context: KnownStatsFactoryContext,
      options: StatsOptions,
    ) => {
      const statsCompilation = context.getStatsCompilation(compilation);
      if (!context.makePathsRelative) {
        context.makePathsRelative = makePathsRelative.bindContextCache(
          compilation.compiler.context,
          compilation.compiler.root,
        );
      }
      if (!context.cachedGetErrors) {
        const map = new WeakMap();
        context.cachedGetErrors = (compilation) => {
          // return empty errors for stale compilation
          // TODO: Find a better way to handle accessing stats from stale compilations
          if (compilation.compiler._lastCompilation !== compilation) {
            return [];
          }
          const cache = map.get(compilation);
          if (cache) return cache;
          const errors = statsCompilation.errors;
          map.set(compilation, errors);
          return errors;
        };
      }
      if (!context.cachedGetWarnings) {
        const map = new WeakMap();
        context.cachedGetWarnings = (compilation) => {
          // return empty errors for stale compilation
          // TODO: Find a better way to handle accessing stats from stale compilations
          if (compilation.compiler._lastCompilation !== compilation) {
            return [];
          }
          const cache = map.get(compilation);
          if (cache) return cache;
          const warnings = compilation
            .__internal_getInner()
            .createStatsWarnings(compilation.getWarnings(), !!options.colors);
          map.set(compilation, warnings);
          return warnings;
        };
      }
      if (compilation.name) {
        object.name = compilation.name;
      }
      // TODO: support compilation.needAdditionalPass
      const logging = options.logging!;
      const loggingDebug = options.loggingDebug as ((
        value: string,
      ) => boolean)[];
      const loggingTrace = options.loggingTrace!;
      if (logging || (loggingDebug && loggingDebug.length > 0)) {
        let collapsedGroups = false;
        let acceptedTypes: number;
        if (
          logging === 'verbose' ||
          (loggingDebug && loggingDebug.length > 0)
        ) {
          acceptedTypes = getLogTypesBitFlag([
            LogType.error,
            LogType.warn,
            LogType.info,
            LogType.log,
            LogType.debug,
            LogType.group,
            LogType.groupEnd,
            LogType.groupCollapsed,
            LogType.profile,
            LogType.profileEnd,
            LogType.time,
            LogType.status,
            LogType.clear,
            LogType.cache,
          ]);
          collapsedGroups = true;
        } else if (logging === 'log' || logging === true) {
          acceptedTypes = getLogTypesBitFlag([
            LogType.error,
            LogType.warn,
            LogType.info,
            LogType.log,
            LogType.group,
            LogType.groupEnd,
            LogType.groupCollapsed,
            LogType.clear,
          ]);
        } else if (logging === 'info') {
          acceptedTypes = getLogTypesBitFlag([
            LogType.error,
            LogType.warn,
            LogType.info,
          ]);
        } else if (logging === 'warn') {
          acceptedTypes = getLogTypesBitFlag([LogType.error, LogType.warn]);
        } else if (logging === 'error') {
          acceptedTypes = getLogTypesBitFlag([LogType.error]);
        } else {
          acceptedTypes = getLogTypesBitFlag([]);
        }
        object.logging = {};
        const compilationLogging = new Map<string, LogEntry[]>();
        for (const [origin, logEntries] of compilation.logging) {
          compilationLogging.set(origin, [...logEntries]);
        }
        for (const { name, ...rest } of context
          .getInner(compilation)
          .getLogging(acceptedTypes)) {
          const value = compilationLogging.get(name);
          const entry: LogEntry = {
            type: rest.type,
            trace: rest.trace,
            args: rest.args ?? [],
          };
          if (value) {
            value.push(entry);
          } else {
            compilationLogging.set(name, [entry]);
          }
        }
        let depthInCollapsedGroup = 0;
        for (const [origin, logEntries] of compilationLogging) {
          const debugMode = loggingDebug.some((fn) => fn(origin));
          if (logging === false && !debugMode) continue;
          const groupStack: KnownStatsLoggingEntry[] = [];
          const rootList: KnownStatsLoggingEntry[] = [];
          let currentList = rootList;
          let processedLogEntries = 0;
          for (const entry of logEntries) {
            let type = entry.type;
            const typeBitFlag = getLogTypeBitFlag(type as LogTypeEnum);
            if (!debugMode && (acceptedTypes & typeBitFlag) !== typeBitFlag)
              continue;
            // Expand groups in verbose and debug modes
            if (
              type === LogType.groupCollapsed &&
              (debugMode || collapsedGroups)
            )
              type = LogType.group;

            if (depthInCollapsedGroup === 0) {
              processedLogEntries++;
            }

            if (type === LogType.groupEnd) {
              groupStack.pop();
              if (groupStack.length > 0) {
                currentList = groupStack[groupStack.length - 1].children!;
              } else {
                currentList = rootList;
              }
              if (depthInCollapsedGroup > 0) depthInCollapsedGroup--;
              continue;
            }

            let message;
            if (entry.type === LogType.time) {
              const [label, first, second] =
                /** @type {[string, number, number]} */
                entry.args;

              if (typeof first === 'number' && typeof second === 'number') {
                message = `${label}: ${first * 1000 + second / 1000000} ms`;
              }
            }
            if (!message) {
              message = entry.args?.length
                ? util.format(entry.args[0], ...entry.args.slice(1))
                : '';
            }

            const newEntry: KnownStatsLoggingEntry = {
              type,
              message: message || '',
              trace: loggingTrace ? entry.trace : undefined,
              children:
                type === LogType.group || type === LogType.groupCollapsed
                  ? []
                  : undefined,
            };
            currentList.push(newEntry);
            if (newEntry.children) {
              groupStack.push(newEntry);
              currentList = newEntry.children;
              if (depthInCollapsedGroup > 0) {
                depthInCollapsedGroup++;
              } else if (type === LogType.groupCollapsed) {
                depthInCollapsedGroup = 1;
              }
            }
          }
          object.logging[origin] = {
            entries: rootList,
            filteredEntries: logEntries.length - processedLogEntries,
            debug: debugMode,
          };
        }
      }
    },
    hash: (object, compilation, context: KnownStatsFactoryContext) => {
      const statsCompilation = context.getStatsCompilation(compilation);
      object.hash = statsCompilation.hash;
    },
    cacheInfo: (object, compilation, context: KnownStatsFactoryContext) => {
      const { cacheInfo } = context.getStatsCompilation(compilation);
      if (cacheInfo) {
        object.cacheInfo = Object.fromEntries(
          Object.entries(cacheInfo).sort(([a], [b]) => a.localeCompare(b)),
        );
      }
    },
    version: (object) => {
      object.version = WEBPACK_VERSION;
      object.rspackVersion = RSPACK_VERSION;
    },
    env: (object, _compilation, _context, { _env }) => {
      object.env = _env;
    },
    timings: (object, compilation) => {
      object.time = compilation.endTime! - compilation.startTime!;
    },
    builtAt: (object, compilation) => {
      object.builtAt = compilation.endTime;
    },
    publicPath: (object, compilation) => {
      if (typeof compilation.outputOptions.publicPath === 'function') {
        throw new DeadlockRiskError(
          "publicPath as function can't be used with stats.publicPath=true, which may cause deadlock risk, consider setting stats.publicPath=false in rspack config",
        );
      }
      object.publicPath = compilation.getPath(
        compilation.outputOptions.publicPath || '',
      );
    },
    outputPath: (object, compilation) => {
      object.outputPath = compilation.outputOptions.path;
    },
    assets: (
      object,
      compilation,
      context: KnownStatsFactoryContext,
      options,
      factory,
    ) => {
      const { type, getStatsCompilation } = context;

      const statsCompilation = getStatsCompilation(compilation);

      const compilationAssets = statsCompilation.assets!;
      const assetsByChunkName = statsCompilation.assetsByChunkName!;

      const assetMap: Map<string, PreprocessedAsset> = new Map();
      const assets: Set<PreprocessedAsset> = new Set();

      for (const asset of compilationAssets) {
        const item: PreprocessedAsset = {
          ...asset,
          type: 'asset',
          related: [],
        };
        assets.add(item);
        assetMap.set(asset.name, item);
      }

      for (const item of assetMap.values()) {
        const related = item.info.related;
        if (!related) continue;
        for (const { name: type, value: relatedEntry } of related) {
          const deps = Array.isArray(relatedEntry)
            ? relatedEntry
            : [relatedEntry];
          for (const dep of deps) {
            const depItem = assetMap.get(dep);
            if (!depItem) continue;
            assets.delete(depItem);
            depItem.type = type;
            item.related = item.related || [];
            item.related.push(depItem);
          }
        }
      }

      object.assetsByChunkName = Object.fromEntries(
        assetsByChunkName.map(({ name, files }) => [name, files]),
      );

      const groupedAssets = factory.create(`${type}.assets`, [...assets], {
        ...context,
      });
      const limited = spaceLimited(
        groupedAssets,
        options.assetsSpace ?? Number.POSITIVE_INFINITY,
      );
      object.assets = limited.children;
      object.filteredAssets = limited.filteredChildren;
    },
    chunks: (
      object,
      compilation,
      context: KnownStatsFactoryContext,
      _options: NormalizedStatsOptions,
      factory,
    ) => {
      const { type, getStatsCompilation } = context;
      const { chunks } = getStatsCompilation(compilation);
      object.chunks = factory.create(
        `${type}.chunks`,
        chunks,
        context,
      ) as StatsChunk[];
    },
    modules: (
      object,
      compilation,
      context: KnownStatsFactoryContext,
      options: NormalizedStatsOptions,
      factory,
    ) => {
      const { type, getStatsCompilation } = context;
      const moduleList = getStatsModuleTable(
        getStatsCompilation(compilation),
      ).topLevel();
      const modulesType = `${type}.modules`;
      const modulesContext = { ...context, [STATS_MODULE_LIST]: moduleList };
      const limited =
        factory.createLimitedModules?.(
          modulesType,
          moduleList.modules,
          modulesContext,
          options.modulesSpace,
        ) ??
        spaceLimited(
          factory.create(modulesType, moduleList.modules, modulesContext),
          options.modulesSpace,
        );
      object.modules = limited.children;
      object.filteredModules = limited.filteredChildren;
    },
    entrypoints: (
      object,
      compilation,
      context: KnownStatsFactoryContext,
      { entrypoints, chunkGroups, chunkGroupAuxiliary, chunkGroupChildren },
      factory,
    ) => {
      const { type, getStatsCompilation } = context;
      const statsCompilation = getStatsCompilation(compilation);
      const array = statsCompilation.entrypoints!.map((entrypoint) => ({
        name: entrypoint.name,
        chunkGroup: entrypoint,
      }));

      if (entrypoints === 'auto' && !chunkGroups) {
        if (array.length > 5) return;
        if (
          !chunkGroupChildren &&
          array.every(({ chunkGroup }) => {
            if (chunkGroup.chunks.length !== 1) return false;
            return (
              chunkGroup.assets.length === 1 &&
              (!chunkGroupAuxiliary || chunkGroup.auxiliaryAssets?.length === 0)
            );
          })
        ) {
          return;
        }
      }

      object.entrypoints = factory.create(
        `${type}.entrypoints`,
        array,
        context,
      );
    },
    chunkGroups: (
      object,
      compilation,
      context: KnownStatsFactoryContext,
      _,
      factory,
    ) => {
      const { type, getStatsCompilation } = context;
      const statsCompilation = getStatsCompilation(compilation);
      const namedChunkGroups = statsCompilation.namedChunkGroups!.map((cg) => ({
        name: cg.name,
        chunkGroup: cg,
      }));

      object.namedChunkGroups = factory.create(
        `${type}.namedChunkGroups`,
        namedChunkGroups,
        context,
      );
    },
    errors: (
      object,
      compilation,
      context: KnownStatsFactoryContext,
      options,
      factory,
    ) => {
      const { type, cachedGetErrors } = context;
      const rawErrors = cachedGetErrors!(compilation);
      const factorizedErrors = factory.create(
        `${type}.errors`,
        cachedGetErrors!(compilation),
        context,
      );
      let filtered = 0;
      if (options.errorDetails === 'auto' && rawErrors.length >= 3) {
        filtered = rawErrors.reduce(
          (count, e) => count + (typeof e !== 'string' && e.details ? 1 : 0),
          0,
        );
      }
      if (
        options.errorDetails === true ||
        !Number.isFinite(options.errorsSpace)
      ) {
        object.errors = factorizedErrors;
        if (filtered) object.filteredErrorDetailsCount = filtered;
        return;
      }
      const { errors, filtered: filteredBySpace } = errorsSpaceLimit(
        factorizedErrors,
        options.errorsSpace,
      );
      object.filteredErrorDetailsCount = filtered + filteredBySpace;
      object.errors = errors;
    },
    errorsCount: (
      object,
      compilation,
      { cachedGetErrors }: KnownStatsFactoryContext,
    ) => {
      object.errorsCount = countWithChildren(compilation, (c) =>
        cachedGetErrors!(c),
      );
    },
    warnings: (
      object,
      compilation,
      context: KnownStatsFactoryContext,
      options,
      factory,
    ) => {
      const { type, cachedGetWarnings } = context;
      const rawWarnings = factory.create(
        `${type}.warnings`,
        cachedGetWarnings!(compilation),
        context,
      );
      let filtered = 0;
      if (options.errorDetails === 'auto') {
        filtered = cachedGetWarnings!(compilation).reduce(
          (count, e) => count + (typeof e !== 'string' && e.details ? 1 : 0),
          0,
        );
      }
      if (
        options.errorDetails === true ||
        !Number.isFinite(options.warningsSpace)
      ) {
        object.warnings = rawWarnings;
        if (filtered) object.filteredWarningDetailsCount = filtered;
        return;
      }
      const { errors: warnings, filtered: filteredBySpace } = errorsSpaceLimit(
        rawWarnings,
        options.warningsSpace,
      );
      object.filteredWarningDetailsCount = filtered + filteredBySpace;
      object.warnings = warnings;
    },
    warningsCount: (object, compilation, context: KnownStatsFactoryContext) => {
      const { cachedGetWarnings } = context;
      object.warningsCount = countWithChildren(compilation, (c) => {
        return cachedGetWarnings!(c);
      });
    },
    children: (object, compilation, context, _options, factory) => {
      const { type } = context;

      object.children = factory.create(
        `${type}.children`,
        compilation.children,
        context,
      );
    },
  },
  asset: {
    _: (object, asset, context: KnownStatsFactoryContext, options, factory) => {
      object.type = asset.type;
      object.name = asset.name;
      object.size = asset.size;
      object.emitted = asset.emitted;
      object.info = {
        ...asset.info,
        related: Object.fromEntries(
          asset.info.related.map((i) => [i.name, i.value]),
        ),
      };
      // - comparedForEmit
      const cached = !object.emitted;
      object.cached = cached;
      if (!cached || options.cachedAssets) {
        Object.assign(
          object,
          factory.create(`${context.type}$visible`, asset, context),
        );
      }
    },
  },
  asset$visible: {
    _: (object, asset) => {
      object.chunkNames = asset.chunkNames;
      object.chunkIdHints = asset.chunkIdHints.filter(Boolean);
      object.auxiliaryChunkNames = asset.auxiliaryChunkNames;
      object.auxiliaryChunkIdHints =
        asset.auxiliaryChunkIdHints.filter(Boolean);
    },
    relatedAssets: (object, asset, context, _options, factory) => {
      const { type } = context;
      object.related = factory.create(
        `${type.slice(0, -8)}.related`,
        asset.related,
        context,
      );
      object.filteredRelated = asset.related
        ? asset.related.length - object.related!.length
        : undefined;
    },
    ids: (object, asset) => {
      object.chunks = asset.chunks;
      object.auxiliaryChunks = asset.auxiliaryChunks;
    },
    performance: (object, asset) => {
      object.isOverSizeLimit = asset.info.isOverSizeLimit;
    },
  },
  chunkGroup: {
    _: (
      object,
      { name, chunkGroup },
      _context: KnownStatsFactoryContext,
      { chunkGroupMaxAssets },
    ) => {
      object.name = name;
      object.chunks = chunkGroup.chunks;
      object.assets = chunkGroup.assets;
      object.filteredAssets =
        chunkGroup.assets.length <= chunkGroupMaxAssets
          ? 0
          : chunkGroup.assets.length;
      object.assetsSize = chunkGroup.assetsSize;
      object.auxiliaryAssets = chunkGroup.auxiliaryAssets;
      object.auxiliaryAssetsSize = chunkGroup.auxiliaryAssetsSize;
      object.children = chunkGroup.children;
      object.childAssets = chunkGroup.childAssets;
    },
    performance: (object, { chunkGroup }) => {
      object.isOverSizeLimit = chunkGroup.isOverSizeLimit;
    },
  },
  module: {
    _: (object, module, context, options, factory) => {
      const { type } = context;
      object.type = module.type;
      object.moduleType = module.moduleType;
      object.layer = module.layer;
      object.size = module.size;
      // The same snapshot can appear in multiple module lists.
      object.sizes = { ...module.sizes };
      object.built = module.built;
      object.codeGenerated = module.codeGenerated;
      object.buildTimeExecuted = module.buildTimeExecuted;
      object.cached = module.cached;
      if (module.built || module.codeGenerated || options.cachedModules) {
        Object.assign(
          object,
          factory.create(`${type}$visible`, module, context),
        );
      }
    },
  },
  module$visible: {
    _: (object, module, context, _options, factory) => {
      const {
        type,
        [STATS_MODULE_LIST]: moduleList,
        [STATS_MODULE_ROW]: moduleRow,
      } = context;
      if (module.identifier !== undefined) {
        object.identifier = module.identifier;
        object.name = module.name;
      }
      object.nameForCondition = module.nameForCondition;
      object.index = module.preOrderIndex;
      object.preOrderIndex = module.preOrderIndex;
      object.index2 = module.postOrderIndex;
      object.postOrderIndex = module.postOrderIndex;
      object.cacheable = module.cacheable;
      object.optional = module.optional;
      object.orphan = module.orphan;
      object.dependent = moduleList?.dependent(moduleRow);
      const { issuer, issuerPath } = module;
      object.issuer = issuer?.identifier;
      object.issuerName = issuer?.name;
      object.issuerPath =
        issuer &&
        factory.create(`${type.slice(0, -8)}.issuerPath`, issuerPath, context);
      object.failed = module.failed;
      object.errors = module.errors;
      object.warnings = module.warnings;
    },
    ids: (object, module) => {
      if (module.identifier !== undefined) {
        object.id = module.id;
      }
      object.issuerId = module.issuer?.id;
      object.chunks = module.chunks;
    },
    moduleAssets: (object, module) => {
      object.assets = module.assets;
    },
    reasons: (object, module, context, options, factory) => {
      const {
        type,
        [STATS_MODULE_LIST]: moduleList,
        [STATS_MODULE_ROW]: moduleRow,
      } = context;
      const viewId = moduleList?.reasonViewId(moduleRow);
      const reasonTable = moduleList?.reasonTable;
      if (reasonTable && viewId !== undefined && moduleRow === undefined) {
        extractPackedModuleReasons(
          object,
          reasonTable,
          viewId,
          options.reasonsSpace,
          !!options.ids,
          !!options.orphanModules,
        );
        return;
      }
      const groupsReasons = factory.create(
        `${type.slice(0, -8)}.reasons`,
        module.reasons ?? [],
        context,
      );
      const limited = spaceLimited(groupsReasons, options.reasonsSpace);
      object.reasons = limited.children;
      object.filteredReasons = limited.filteredChildren;
    },
    source: (object, module) => {
      object.source = module.source;
    },
    usedExports: (object, _module, context) => {
      const usedExports = context[STATS_MODULE_LIST]?.usedExports(
        context[STATS_MODULE_ROW],
      );
      object.usedExports =
        usedExports == null || typeof usedExports === 'boolean'
          ? (usedExports ?? null)
          : usedExports.slice();
    },
    providedExports: (object, module) => {
      object.providedExports = module.providedExports ?? null;
    },
    optimizationBailout: (object, module) => {
      object.optimizationBailout = module.optimizationBailout ?? null;
    },
    depth: (object, module) => {
      object.depth = module.depth;
    },
    nestedModules: (object, _module, context, options, factory) => {
      const { type } = context;
      const moduleList = context[STATS_MODULE_LIST]?.nestedModules(
        context[STATS_MODULE_ROW],
      );
      if (moduleList?.modules.length) {
        const groupedModules = factory.create(
          `${type.slice(0, -8)}.modules`,
          moduleList.modules,
          { ...context, [STATS_MODULE_LIST]: moduleList },
        );
        const limited = spaceLimited(
          groupedModules,
          options.nestedModulesSpace,
        );
        object.modules = limited.children;
        object.filteredModules = limited.filteredChildren;
      }
    },
  },
  moduleIssuer: {
    _: (object, module, _context, _options, _factory) => {
      if (module.identifier !== undefined) {
        object.identifier = module.identifier;
        object.name = module.name;
      }
    },
    ids: (object, module) => {
      object.id = module.id;
    },
  },
  moduleReason: MODULE_REASON_EXTRACTORS,
  chunk: {
    _: (object, chunk) => {
      object.type = chunk.type;
      object.rendered = chunk.rendered;
      object.initial = chunk.initial;
      object.entry = chunk.entry;
      object.reason = chunk.reason;
      object.size = chunk.size;
      object.sizes = { ...chunk.sizes };
      object.names = chunk.names;
      object.idHints = chunk.idHints;
      object.runtime = chunk.runtime;
      object.files = chunk.files;
      object.auxiliaryFiles = chunk.auxiliaryFiles;
      object.hash = chunk.hash;
      object.childrenByOrder = chunk.childrenByOrder;
    },
    ids: (object, chunk) => {
      object.id = chunk.id;
    },
    chunkRelations: (object, chunk) => {
      object.siblings = chunk.siblings;
      object.parents = chunk.parents;
      object.children = chunk.children;
    },
    chunkModules: (object, chunk, context, options, factory) => {
      const { type, compilation, getStatsCompilation } = context;
      const moduleList = chunk.moduleListId
        ? getStatsModuleTable(getStatsCompilation(compilation)).list(
            chunk.moduleListId,
          )
        : undefined;
      const groupedModules = factory.create(
        `${type}.modules`,
        moduleList?.modules ?? [],
        { ...context, [STATS_MODULE_LIST]: moduleList },
      );
      const limited = spaceLimited(groupedModules, options.chunkModulesSpace);
      object.modules = limited.children;
      object.filteredModules = limited.filteredChildren;
    },
    chunkOrigins: (object, chunk, context, _options, factory) => {
      const { type } = context;
      object.origins = factory.create(
        `${type}.origins`,
        chunk.origins,
        context,
      );
    },
  },
  chunkOrigin: {
    _: (object, origin, _context) => {
      const { module, loc, request } = origin;
      const statsChunkOrigin = {
        module: module?.identifier ?? '',
        moduleIdentifier: module?.identifier ?? '',
        moduleName: module?.name ?? '',
        loc,
        request,
      };
      Object.assign(object, statsChunkOrigin);
    },
    ids: (object, origin) => {
      object.moduleId = origin.module?.id;
    },
  },
  error: EXTRACT_ERROR,
  warning: EXTRACT_ERROR,
  moduleTraceItem: {
    _: (object, { origin, module, dependencies }, context, _, factory) => {
      const { type } = context;
      object.originIdentifier = origin.identifier;
      object.originName = origin.name;
      object.moduleIdentifier = module.identifier;
      object.moduleName = module.name;
      object.dependencies = factory.create(
        `${type}.dependencies`,
        dependencies,
        context,
      );
    },
    ids: (object, { origin, module }) => {
      object.originId = origin.id;
      object.moduleId = module.id;
    },
  },
  moduleTraceDependency: {
    _: (object, dependency) => {
      object.loc = dependency.loc;
    },
  },
};

const FILTER: Record<
  string,
  Record<
    string,
    (
      thing: any,
      context: StatsFactoryContext,
      options: NormalizedStatsOptions,
    ) => boolean | undefined
  >
> = {
  'module.reasons': {
    '!orphanModules': (reason) => {
      if (reason.moduleChunks === 0) {
        return false;
      }
    },
  },
};

function configureDefaultStatsFactory(
  stats: StatsFactory,
  options: StatsOptions,
) {
  iterateConfig(SIMPLE_EXTRACTORS, options, (hookFor, fn) => {
    stats.hooks.extract
      .for(hookFor)
      .tap('DefaultStatsFactoryPlugin', (obj, data, ctx) =>
        fn(obj, data, ctx, options, stats),
      );
  });
  iterateConfig(FILTER, options, (hookFor, fn) => {
    stats.hooks.filter
      .for(hookFor)
      .tap('DefaultStatsFactoryPlugin', (item, ctx, idx, i) =>
        fn(item, ctx, options, idx, i),
      );
  });
  iterateConfig(SORTERS, options, (hookFor, fn) => {
    stats.hooks.sort
      .for(hookFor)
      .tap('DefaultStatsFactoryPlugin', (comparators, ctx) =>
        fn(comparators, ctx, options),
      );
  });
  iterateConfig(RESULT_SORTERS, options, (hookFor, fn) => {
    stats.hooks.sortResults
      .for(hookFor)
      .tap('DefaultStatsFactoryPlugin', (comparators, ctx) =>
        fn(comparators, ctx, options),
      );
  });
  iterateConfig(RESULT_GROUPERS, options, (hookFor, fn) => {
    stats.hooks.groupResults
      .for(hookFor)
      .tap('DefaultStatsFactoryPlugin', (groupConfigs, ctx) =>
        fn(groupConfigs, ctx, options),
      );
  });
  for (const key of Object.keys(ITEM_NAMES)) {
    const itemName = ITEM_NAMES[key];
    stats.hooks.getItemName
      .for(key)
      .tap('DefaultStatsFactoryPlugin', () => itemName);
  }
  for (const key of Object.keys(MERGER)) {
    const merger = MERGER[key];
    stats.hooks.merge.for(key).tap('DefaultStatsFactoryPlugin', merger);
  }
}

function hasExternalStatsFactoryHooks(compilation: Compilation): boolean {
  const { taps, interceptors } = compilation.hooks.statsFactory;
  return (
    interceptors.length !== 0 ||
    taps.some(({ fn }) => fn !== configureDefaultStatsFactory) ||
    compilation.children.some(hasExternalStatsFactoryHooks)
  );
}

export function canCreateDefaultStatsJson(compilation: Compilation): boolean {
  return (
    compilation.hooks.statsFactory.taps.length === 1 &&
    !hasExternalStatsFactoryHooks(compilation)
  );
}

export class DefaultStatsFactoryPlugin {
  apply(compiler: Compiler) {
    compiler.hooks.compilation.tap(
      'DefaultStatsFactoryPlugin',
      (compilation) => {
        compilation.hooks.statsFactory.tap(
          'DefaultStatsFactoryPlugin',
          configureDefaultStatsFactory,
        );
      },
    );
  }
}

type StatsCallback = (...args: any[]) => any;

function enabledCallbacks(
  config: Record<string, Record<string, Function>>,
  options: StatsOptions,
): Map<string, StatsCallback[]> {
  const callbacks = new Map<string, StatsCallback[]>();
  iterateConfig(config, options, (type, fn) => {
    const list = callbacks.get(type);
    if (list) list.push(fn as StatsCallback);
    else callbacks.set(type, [fn as StatsCallback]);
  });
  return callbacks;
}

function* statsTypes(type: string): Iterable<string> {
  for (;;) {
    yield type;
    const dot = type.indexOf('.');
    if (dot === -1) return;
    type = type.slice(dot + 1);
  }
}

function callbacksForType(
  callbacks: Map<string, StatsCallback[]>,
  type: string,
): StatsCallback[] {
  const result: StatsCallback[] = [];
  for (const name of statsTypes(type)) {
    const list = callbacks.get(name);
    if (list) result.push(...list);
  }
  return result;
}

export function createDefaultStatsJson(
  compilation: Compilation,
  options: StatsOptions,
  context: Omit<KnownStatsFactoryContext, 'type'>,
): StatsCompilation {
  const extracts = enabledCallbacks(SIMPLE_EXTRACTORS, options);
  const filters = enabledCallbacks(FILTER, options);
  const sorters = enabledCallbacks(SORTERS, options);
  const resultSorters = enabledCallbacks(RESULT_SORTERS, options);
  const groupers = enabledCallbacks(RESULT_GROUPERS, options);
  const extractByType = new Map<string, StatsCallback[]>();
  type ArrayPlan = ReturnType<typeof arrayPlan>;
  const arraysByType = new Map<string, ArrayPlan>();

  function arrayPlan(type: string) {
    const itemType = `${type}[]`;
    let itemName: string | undefined;
    let merge: (typeof MERGER)[string] | undefined;
    for (const name of statsTypes(itemType)) {
      itemName = ITEM_NAMES[name];
      if (itemName !== undefined) break;
    }
    for (const name of statsTypes(type)) {
      merge = MERGER[name];
      if (merge !== undefined) break;
    }
    return {
      itemName,
      itemType: itemName === undefined ? itemType : `${itemType}.${itemName}`,
      filters: callbacksForType(filters, type),
      sorters: callbacksForType(sorters, type),
      resultSorters: callbacksForType(resultSorters, type),
      groupers: callbacksForType(groupers, type),
      merge,
    };
  }

  const factory = {
    create,
    createLimitedModules(
      type: string,
      modules: ModuleSnapshot[],
      context: StatsFactoryContext,
      space: number,
    ) {
      if (Number.isSafeInteger(space) && space >= 0 && space < modules.length) {
        return create(type, modules, context, space);
      }
    },
  };
  function create(
    type: string,
    data: any,
    context: StatsFactoryContext,
    modulesSpace?: number,
  ): any {
    const parentType = context.type;
    context.type = type;
    try {
      if (!Array.isArray(data)) {
        let extractors = extractByType.get(type);
        if (extractors === undefined) {
          extractors = callbacksForType(extracts, type);
          extractByType.set(type, extractors);
        }
        const object = {};
        for (const extract of extractors) {
          extract(object, data, context, options, factory);
        }
        return object;
      }

      let plan = arraysByType.get(type);
      if (plan === undefined) {
        plan = arrayPlan(type);
        arraysByType.set(type, plan);
      }
      const statsModuleList = context[STATS_MODULE_LIST];
      const moduleList =
        statsModuleList?.modules === data ? statsModuleList : undefined;
      let visibleModules: number | undefined;
      // The raw module comparator already sorts by depth first. The default
      // result sort is stable, so sorting by depth again keeps that order.
      if (modulesSpace !== undefined) {
        if (
          !moduleList ||
          plan.filters.length ||
          plan.merge ||
          (options.modulesSort && options.modulesSort !== 'depth')
        ) {
          return undefined;
        }

        // Grouped results must create their groups after extracting the rows.
        const groups: GroupConfig<any>[] = [];
        for (const group of plan.groupers) group(groups, context, options);
        if (groups.length) return undefined;

        if (modulesSpace === 0) {
          return { children: undefined, filteredChildren: data.length };
        }
        // Reserve one line for the number of omitted modules.
        visibleModules = modulesSpace - 1;
      }

      let items = data;
      let sourceOffsets: number[] | undefined;
      if (plan.filters.length) {
        const filterItem = (item: any) => {
          for (const filter of plan.filters) {
            const include = filter(item, context, options);
            if (include !== undefined) return include;
          }
          return true;
        };
        if (moduleList) {
          sourceOffsets = moduleList
            .sourceOffsets()
            .filter((listOffset) => filterItem(data[listOffset]));
        } else {
          items = data.filter(filterItem);
        }
      }
      if (plan.sorters.length) {
        const comparators: Comparator[] = [];
        for (const sort of plan.sorters) sort(comparators, context, options);
        if (comparators.length) {
          const compare = concatComparators(...comparators);
          if (moduleList) {
            if (!sourceOffsets) {
              // Keep native order when it already matches the JS comparator.
              let i = 1;
              while (i < data.length && compare(data[i - 1], data[i]) <= 0) i++;
              if (i < data.length) sourceOffsets = moduleList.sourceOffsets();
            }
            sourceOffsets?.sort((a, b) => compare(data[a], data[b]));
          } else {
            if (items === data) items = items.slice();
            items.sort(compare);
          }
        }
      }

      let results: any[];
      if (plan.itemName === 'compilation') {
        results = items.map((child: Compilation) =>
          create(plan.itemType, child, { ...context, compilation: child }),
        );
      } else if (moduleList) {
        const previousModuleRow = moduleList.currentModuleRow;
        results = [];
        try {
          const length = visibleModules ?? sourceOffsets?.length ?? data.length;
          for (let i = 0; i < length; i++) {
            const listOffset = sourceOffsets ? sourceOffsets[i] : i;
            moduleList.currentModuleRow =
              moduleList.firstModuleRow + listOffset;
            results.push(create(plan.itemType, data[listOffset], context));
          }
        } finally {
          moduleList.currentModuleRow = previousModuleRow;
        }
      } else {
        results = items.map((item) => create(plan.itemType, item, context));
      }

      if (plan.resultSorters.length) {
        const comparators: Comparator[] = [];
        for (const sort of plan.resultSorters)
          sort(comparators, context, options);
        if (comparators.length) results.sort(concatComparators(...comparators));
      }
      if (visibleModules !== undefined) {
        return {
          children: results,
          filteredChildren: data.length - visibleModules,
        };
      }
      if (plan.groupers.length) {
        const groups: GroupConfig<any>[] = [];
        for (const group of plan.groupers) group(groups, context, options);
        if (groups.length) results = smartGrouping(results, groups);
      }
      return plan.merge ? plan.merge(results) : results;
    } finally {
      context.type = parentType;
    }
  }

  // Built-in extractors only need the fixed context fields. Custom hooks
  // still receive a separate context at each level from StatsFactory.
  return create('compilation', compilation, {
    ...context,
    type: 'compilation',
  });
}
