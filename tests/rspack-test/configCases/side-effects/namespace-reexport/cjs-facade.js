import * as cjsNs from "./cjs-getter.cjs";
import * as bridgeNs from "./esm-to-cjs-bridge";
import * as starBridgeNs from "./esm-to-cjs-star-bridge";

export const unusedPlainCjs = cjsNs.value;
export const unusedNamedBridge = bridgeNs.value;
export const unusedStarBridge = starBridgeNs.value;
const unusedLocalCjs = cjsNs.value;
export { unusedLocalCjs as _unusedAlias };
const trulyUnexportedLocalCjs = cjsNs.value;

const makeFn = () => x => x;
const fn = /*#__PURE__*/ makeFn();
export const unusedPureCallWithCjsArg = /*#__PURE__*/ fn(cjsNs.value);
const unexportedPureCallWithCjsArg = /*#__PURE__*/ fn(cjsNs.value);

const recordLazyWrapper = () => {
	globalThis.__lazyWrapperEvaluated = true;
};
export const unusedArrayWithLazyCjs = [
	/*#__PURE__*/ recordLazyWrapper(),
	() => cjsNs.value
];

export const keepCjsFacadeAlive = "ok";
