import type { JsStatsReasonTable, ModuleSnapshot } from '@rspack/binding';

export interface RawStatsModuleReason {
  active: boolean;
  module?: ModuleSnapshot;
  resolvedModule?: ModuleSnapshot;
  moduleChunks?: number;
  type?: string;
  userRequest?: string;
  explanation?: string;
  loc?: string;
}

type ReasonModuleFields = {
  identifiers: ModuleSnapshot['identifier'][];
  names: ModuleSnapshot['name'][];
  ids: ModuleSnapshot['id'][];
};

const reasonModuleFieldsByTable = new WeakMap<
  JsStatsReasonTable,
  ReasonModuleFields
>();

export function getReasonModuleFields(
  table: JsStatsReasonTable,
): ReasonModuleFields {
  let fields = reasonModuleFieldsByTable.get(table);
  if (fields) return fields;

  // Reasons can refer to both full and identity-only snapshots. Read each
  // snapshot once so the per-reason loop uses the same property layout.
  const length = table.modules.length + 1;
  const identifiers = new Array<ModuleSnapshot['identifier']>(length);
  const names = new Array<ModuleSnapshot['name']>(length);
  const ids = new Array<ModuleSnapshot['id']>(length);
  for (let index = 1; index < length; index++) {
    const snapshot = table.modules[index - 1];
    identifiers[index] = snapshot.identifier;
    names[index] = snapshot.name;
    ids[index] = snapshot.id;
  }
  fields = { identifiers, names, ids };
  reasonModuleFieldsByTable.set(table, fields);
  return fields;
}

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
  const {
    activeWords,
    explanationIds,
    listOffsets,
    locIds,
    modules,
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
  const start = listOffsets[list];
  const length = listOffsets[list + 1] - start;
  const reasons = new Array<RawStatsModuleReason>(length);
  for (let i = 0; i < length; i++) {
    const position = order ? table.order![order - 1 + i] : i;
    const row = start + position;
    const origin = originIds[row];
    const resolved = resolvedOriginIds[row];
    const type = typeIds[row];
    const request = requestIds[row];
    const explanation = explanationIds[row];
    const loc = locIds[row];
    // Match the binding's previous property order and omit absent fields.
    const reason: RawStatsModuleReason = {
      active: isReasonActive(activeWords, activity, position),
    };
    if (origin) reason.module = modules[origin - 1];
    if (resolved) reason.resolvedModule = modules[resolved - 1];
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

const rawReasonsByTable = new WeakMap<
  JsStatsReasonTable,
  Map<number, RawStatsModuleReason[]>
>();

export function getRawStatsReasons(
  table: JsStatsReasonTable,
  viewId: number,
): RawStatsModuleReason[] {
  if (viewId === 0) return [];
  let rawReasonsByView = rawReasonsByTable.get(table);
  if (!rawReasonsByView) {
    rawReasonsByView = new Map();
    rawReasonsByTable.set(table, rawReasonsByView);
  }
  let reasons = rawReasonsByView.get(viewId);
  if (!reasons) {
    reasons = decodeRawReasons(table, viewId);
    rawReasonsByView.set(viewId, reasons);
  }
  return reasons;
}
