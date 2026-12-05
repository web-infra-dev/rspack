import * as cjsNs from "./cjs-getter.cjs";
import * as flaggedNs from "./cjs-flagged-getter.cjs";
import * as bridgeNs from "./esm-to-cjs-bridge";
import * as starBridgeNs from "./esm-to-cjs-star-bridge";

export const unusedPlainCjs = cjsNs.value;
export const unusedFlaggedCjs = flaggedNs.value;
export const unusedNamedBridge = bridgeNs.value;
export const unusedStarBridge = starBridgeNs.value;
const unusedLocalCjs = cjsNs.value;
export { unusedLocalCjs as _unusedAlias };
const trulyUnexportedLocalCjs = cjsNs.value;

export const keepCjsFacadeAlive = "ok";
