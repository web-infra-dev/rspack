const state = (globalThis[BUNDLE_KEY] ??= {});
state.inlinedOrderBReady = state.inlinedOrderReady;
export const INLINED_B = 20;
