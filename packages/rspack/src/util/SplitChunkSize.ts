import type { RawSplitChunkSizes } from '@rspack/binding';
import type {
  OptimizationSplitChunksOptions,
  RspackOptionsNormalized,
} from '../config';

type Optimization = RspackOptionsNormalized['optimization'];

interface SplitChunksDefaultMinSizeMeta {
  defaultMinSize?: number;
  trackedOptimization?: Optimization;
  trackedSplitChunks?: OptimizationSplitChunksOptions;
  trackedGetter?: () => OptimizationSplitChunksOptions['minSize'];
  minSizeReadCount: number;
  minSizeExplicitlySet?: boolean;
  zeroMinSizeTypes: Set<string>;
}

const DEFAULT_MIN_SIZE_META = new WeakMap<
  RspackOptionsNormalized,
  SplitChunksDefaultMinSizeMeta
>();

function getOrCreateMeta(
  options: RspackOptionsNormalized,
): SplitChunksDefaultMinSizeMeta {
  let meta = DEFAULT_MIN_SIZE_META.get(options);
  if (!meta) {
    meta = { minSizeReadCount: 0, zeroMinSizeTypes: new Set() };
    DEFAULT_MIN_SIZE_META.set(options, meta);
  }
  return meta;
}

function canRedefineDataProperty(obj: object, prop: PropertyKey): boolean {
  if (!Object.isExtensible(obj)) {
    return false;
  }
  const desc = Object.getOwnPropertyDescriptor(obj, prop);
  return !desc || (Boolean(desc.configurable) && !desc.get && !desc.set);
}

function trackMinSizeProperty(
  splitChunks: OptimizationSplitChunksOptions,
  meta: SplitChunksDefaultMinSizeMeta,
): void {
  const desc = Object.getOwnPropertyDescriptor(splitChunks, 'minSize');
  if (desc && (desc.get || desc.set)) {
    if (desc.get !== meta.trackedGetter) {
      meta.minSizeExplicitlySet = true;
    }
    return;
  }
  if (!canRedefineDataProperty(splitChunks, 'minSize')) {
    meta.trackedSplitChunks = splitChunks;
    meta.trackedGetter = undefined;
    return;
  }

  let currentValue: OptimizationSplitChunksOptions['minSize'] =
    meta.defaultMinSize;
  const getter = () => {
    if (meta.trackedSplitChunks === splitChunks) {
      meta.minSizeReadCount += 1;
    }
    return currentValue;
  };
  meta.trackedSplitChunks = splitChunks;
  meta.trackedGetter = getter;

  Object.defineProperty(splitChunks, 'minSize', {
    configurable: true,
    enumerable: true,
    get: getter,
    set(value: OptimizationSplitChunksOptions['minSize']) {
      currentValue = value;
      if (meta.trackedSplitChunks === splitChunks) {
        meta.minSizeExplicitlySet = true;
      }
    },
  });
}

function isShallowCopyOfDefaultedSplitChunks(
  next: OptimizationSplitChunksOptions,
): boolean {
  return (
    'hidePathInfo' in next &&
    'defaultSizeTypes' in next &&
    'automaticNameDelimiter' in next &&
    'maxAsyncRequests' in next &&
    'maxInitialRequests' in next
  );
}

function trackSplitChunksSlot(
  optimization: Optimization,
  meta: SplitChunksDefaultMinSizeMeta,
): void {
  meta.trackedOptimization = optimization;
  let currentSplitChunks = optimization.splitChunks;
  if (
    currentSplitChunks &&
    !meta.minSizeExplicitlySet &&
    currentSplitChunks.minSize === meta.defaultMinSize &&
    currentSplitChunks !== meta.trackedSplitChunks
  ) {
    trackMinSizeProperty(currentSplitChunks, meta);
  }

  if (!canRedefineDataProperty(optimization, 'splitChunks')) {
    return;
  }

  let readCountAtSlotInit = meta.minSizeReadCount;
  Object.defineProperty(optimization, 'splitChunks', {
    configurable: true,
    enumerable: true,
    get() {
      readCountAtSlotInit = meta.minSizeReadCount;
      return currentSplitChunks;
    },
    set(next: Optimization['splitChunks']) {
      const wasSpreadFromTracked =
        (meta.trackedGetter === undefined ||
          meta.minSizeReadCount > readCountAtSlotInit) &&
        Boolean(next && isShallowCopyOfDefaultedSplitChunks(next));
      currentSplitChunks = next;
      readCountAtSlotInit = meta.minSizeReadCount;
      if (meta.trackedOptimization !== optimization) {
        return;
      }
      if (!next) return;
      if (
        !meta.minSizeExplicitlySet &&
        wasSpreadFromTracked &&
        next.minSize === meta.defaultMinSize
      ) {
        trackMinSizeProperty(next, meta);
      } else if (next !== meta.trackedSplitChunks) {
        meta.minSizeExplicitlySet = true;
      }
    },
  });
}

export function registerSplitChunksZeroMinSizeType(
  options: RspackOptionsNormalized,
  sizeType: string,
): void {
  getOrCreateMeta(options).zeroMinSizeTypes.add(sizeType);
}

export function defineSplitChunksDefaultMinSize(
  options: RspackOptionsNormalized,
  defaultMinSize: number,
): void {
  const meta = getOrCreateMeta(options);
  meta.defaultMinSize = defaultMinSize;
  meta.minSizeExplicitlySet = false;

  let currentOptimization = options.optimization;
  if (currentOptimization.splitChunks) {
    trackMinSizeProperty(currentOptimization.splitChunks, meta);
  }
  trackSplitChunksSlot(currentOptimization, meta);

  if (!canRedefineDataProperty(options, 'optimization')) {
    return;
  }

  let readCountAtOptGet = meta.minSizeReadCount;
  Object.defineProperty(options, 'optimization', {
    configurable: true,
    enumerable: true,
    get() {
      readCountAtOptGet = meta.minSizeReadCount;
      return currentOptimization;
    },
    set(next: Optimization) {
      const prevSplitChunks = currentOptimization?.splitChunks;
      const wasSpread =
        next?.splitChunks === prevSplitChunks ||
        meta.minSizeReadCount > readCountAtOptGet;
      currentOptimization = next;
      readCountAtOptGet = meta.minSizeReadCount;
      if (!next || !next.splitChunks) return;
      if (
        !meta.minSizeExplicitlySet &&
        wasSpread &&
        next.splitChunks.minSize === meta.defaultMinSize
      ) {
        trackSplitChunksSlot(next, meta);
      } else {
        meta.minSizeExplicitlySet = true;
      }
    },
  });
}

export function resolveSplitChunksDefaultMinSize(
  options: RspackOptionsNormalized,
  splitChunks: OptimizationSplitChunksOptions,
  minSize: OptimizationSplitChunksOptions['minSize'],
  defaultSizeTypes: string[],
): {
  minSize: OptimizationSplitChunksOptions['minSize'];
  defaultCssMinSize: boolean;
} {
  if (
    options.optimization.splitChunks !== splitChunks ||
    typeof minSize !== 'number'
  ) {
    return { minSize, defaultCssMinSize: false };
  }
  const meta = DEFAULT_MIN_SIZE_META.get(options);
  if (
    !meta ||
    meta.minSizeExplicitlySet ||
    meta.defaultMinSize !== minSize ||
    meta.zeroMinSizeTypes.size === 0
  ) {
    return { minSize, defaultCssMinSize: false };
  }
  if (
    splitChunks === meta.trackedSplitChunks &&
    meta.trackedGetter !== undefined &&
    Object.getOwnPropertyDescriptor(splitChunks, 'minSize')?.get !==
      meta.trackedGetter
  ) {
    return { minSize, defaultCssMinSize: false };
  }

  let hasZeroType = false;
  const sizes: Record<string, number> = {};
  for (const type of defaultSizeTypes) {
    if (meta.zeroMinSizeTypes.has(type)) {
      sizes[type] = 0;
      hasZeroType = true;
    } else {
      sizes[type] = minSize;
    }
  }
  if (!hasZeroType) {
    return { minSize, defaultCssMinSize: false };
  }
  return {
    minSize: sizes,
    defaultCssMinSize: sizes.css === 0,
  };
}

class JsSplitChunkSizes {
  static __to_binding(
    sizes?: number | Record<string, number>,
  ): number | RawSplitChunkSizes | undefined {
    if (typeof sizes === 'number') {
      return sizes;
    }
    if (sizes && typeof sizes === 'object') {
      const chunkSizes: RawSplitChunkSizes = {
        sizes: sizes,
      };
      return chunkSizes;
    }
    return sizes;
  }
}

export { JsSplitChunkSizes };
