// @__NO_SIDE_EFFECTS__
export function unusedExportedPure() {
  globalThis.__UNUSED_EXPORTED_PURE_DROPPED__ = true;
}

// #__NO_SIDE_EFFECTS__
function internalIncludedPure() {
  globalThis.__INTERNAL_INCLUDED_PURE_DROPPED__ = true;
}

const unusedInternal = internalIncludedPure();

export const usedObj = { value: 42 };
