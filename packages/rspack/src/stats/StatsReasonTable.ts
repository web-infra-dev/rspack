import type {
  JsModuleDescriptor,
  JsStatsChunk,
  JsStatsCompilation,
  JsStatsModule,
  JsStatsModuleCommonAttributes,
  JsStatsReasonTable,
} from '@rspack/binding';

export interface RawStatsModuleReason {
  active: boolean;
  moduleDescriptor?: JsModuleDescriptor;
  resolvedModuleDescriptor?: JsModuleDescriptor;
  moduleChunks?: number;
  type?: string;
  userRequest?: string;
  explanation?: string;
  loc?: string;
}

type StatsFactoryModuleAttributes = JsStatsModuleCommonAttributes & {
  reasons?: RawStatsModuleReason[];
};

export interface StatsFactoryModule extends JsStatsModule {
  commonAttributes: StatsFactoryModuleAttributes;
  modules?: StatsFactoryModule[];
}

interface StatsFactoryChunk extends JsStatsChunk {
  modules?: StatsFactoryModule[];
}

export interface StatsFactoryCompilation extends JsStatsCompilation {
  modules?: StatsFactoryModule[];
  chunks?: StatsFactoryChunk[];
}

export const REASON_RECORD_WIDTH = 6;
export const REASON_VIEW_WIDTH = 3;

export function getReasonOriginChunkCount(
  table: JsStatsReasonTable,
  origin: number,
): number | undefined {
  const known =
    table.originChunkCountWords[origin >>> 5] & (1 << (origin & 31));
  return known ? table.originChunkCounts[origin] : undefined;
}

export function isReasonActive(
  words: Uint32Array,
  activity: number,
  position: number,
): boolean {
  return (
    activity === 1 ||
    (activity >= 2 &&
      (words[activity - 2 + (position >>> 5)] & (1 << (position & 31))) !== 0)
  );
}

function decodeRawReasons(
  table: JsStatsReasonTable,
  viewId: number,
): RawStatsModuleReason[] {
  if (viewId === 0) return [];
  const { views, listOffsets, records, moduleSnapshots, strings, activeWords } =
    table;
  const view = (viewId - 1) * REASON_VIEW_WIDTH;
  const list = views[view];
  const activity = views[view + 1];
  const order = views[view + 2];
  const start = listOffsets[list];
  const length = listOffsets[list + 1] - start;
  const reasons = new Array<RawStatsModuleReason>(length);
  for (let i = 0; i < length; i++) {
    const position = order ? table.order![order - 1 + i] : i;
    const row = (start + position) * REASON_RECORD_WIDTH;
    const origin = records[row];
    const resolved = records[row + 1];
    const type = records[row + 2];
    const request = records[row + 3];
    const explanation = records[row + 4];
    const loc = records[row + 5];
    // Match the binding's previous property order and omit absent fields.
    const reason: RawStatsModuleReason = {
      active: isReasonActive(activeWords, activity, position),
    };
    if (origin) reason.moduleDescriptor = moduleSnapshots[origin - 1];
    if (resolved)
      reason.resolvedModuleDescriptor = moduleSnapshots[resolved - 1];
    const moduleChunks = getReasonOriginChunkCount(table, origin);
    if (moduleChunks !== undefined) reason.moduleChunks = moduleChunks;
    if (type) reason.type = strings[type - 1];
    if (request) reason.userRequest = strings[request - 1];
    if (explanation) reason.explanation = strings[explanation - 1];
    if (loc) reason.loc = strings[loc - 1];
    reasons[i] = reason;
  }
  return reasons;
}

export function restoreStatsReasons(
  compilation: StatsFactoryCompilation,
): void {
  const { reasonTable } = compilation;
  if (!reasonTable) return;
  // Preserve exactly the sharing already established by the binding.
  const restored = new WeakMap<
    JsStatsModuleCommonAttributes,
    StatsFactoryModuleAttributes
  >();
  const restore = (modules: StatsFactoryModule[] | undefined) => {
    if (!modules) return;
    for (const module of modules) {
      const { reasonViewId, commonAttributes } = module;
      if (reasonViewId !== undefined) {
        let attributes = restored.get(commonAttributes);
        if (!attributes) {
          // Insert reasons before the fields that followed it in the binding.
          const {
            providedExports,
            optimizationBailout,
            depth,
            source,
            ...head
          } = commonAttributes;
          attributes = head;
          attributes.reasons = decodeRawReasons(reasonTable, reasonViewId);
          if (providedExports !== undefined)
            attributes.providedExports = providedExports;
          if (optimizationBailout !== undefined)
            attributes.optimizationBailout = optimizationBailout;
          if (depth !== undefined) attributes.depth = depth;
          if (source !== undefined) attributes.source = source;
          restored.set(commonAttributes, attributes);
        }
        module.commonAttributes = attributes;
        delete module.reasonViewId;
      }
      restore(module.modules);
    }
  };
  restore(compilation.modules);
  if (compilation.chunks) {
    for (const chunk of compilation.chunks) restore(chunk.modules);
  }
  delete compilation.reasonTable;
}
