export { pureMarker } from "./pure-pkg/pure-reexport";

globalThis.__sideEffectWithUnusedExportsRan = true;
if (globalThis.__onSideEffectRan) {
  globalThis.__onSideEffectRan();
}

export const unusedExport = "UNUSED_EXPORT_MARKER";
export function unusedFn() {
  return "UNUSED_FN_MARKER";
}
