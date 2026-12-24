import type { RawSplitChunkSizes } from '@rspack/binding';
import type { OptimizationSplitChunksOptions } from '../config';

interface SplitChunksDefaultMinSizeMeta {
  defaultMinSize?: number;
  zeroMinSizeTypes: Set<string>;
}

const DEFAULT_MIN_SIZE_META = new WeakMap<
  OptimizationSplitChunksOptions,
  SplitChunksDefaultMinSizeMeta
>();

export function registerSplitChunksZeroMinSizeType(
  splitChunks: OptimizationSplitChunksOptions,
  sizeType: string,
): void {
  let meta = DEFAULT_MIN_SIZE_META.get(splitChunks);
  if (!meta) {
    meta = { zeroMinSizeTypes: new Set() };
    DEFAULT_MIN_SIZE_META.set(splitChunks, meta);
  }
  meta.zeroMinSizeTypes.add(sizeType);
}

export function markSplitChunksDefaultMinSize(
  splitChunks: OptimizationSplitChunksOptions,
  defaultMinSize: number,
): void {
  let meta = DEFAULT_MIN_SIZE_META.get(splitChunks);
  if (!meta) {
    meta = { zeroMinSizeTypes: new Set() };
    DEFAULT_MIN_SIZE_META.set(splitChunks, meta);
  }
  meta.defaultMinSize = defaultMinSize;
}

export function resolveSplitChunksDefaultMinSize(
  splitChunks: OptimizationSplitChunksOptions,
  minSize: OptimizationSplitChunksOptions['minSize'],
  defaultSizeTypes: string[],
): OptimizationSplitChunksOptions['minSize'] {
  if (typeof minSize !== 'number') {
    return minSize;
  }
  const meta = DEFAULT_MIN_SIZE_META.get(splitChunks);
  if (
    !meta ||
    meta.defaultMinSize !== minSize ||
    meta.zeroMinSizeTypes.size === 0
  ) {
    return minSize;
  }
  const sizes: Record<string, number> = {};
  for (const type of defaultSizeTypes) {
    sizes[type] = meta.zeroMinSizeTypes.has(type) ? 0 : minSize;
  }
  return sizes;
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
