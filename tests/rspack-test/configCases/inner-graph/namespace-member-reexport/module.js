import * as internal from "./internal";
import * as deepNs from "./two-level";
import { namedObj } from "./named";
import * as dynNs from "./dynamic";
import * as cjsStarNs from "./cjs-star-bridge";

const wrap = fn => fn;
const getKey = () => "dyn";

export const directA = internal.directA;
export const directB = internal.directB;
export const computedStr = internal["computedStr"];
export const computedTpl = internal[`computedTpl`];
export const pureWrapped = /*#__PURE__*/ wrap(internal.pureWrapped);

const localBinding = internal.localBinding;
export function useLocal() {
	return localBinding;
}

export default internal.defaultExport;

// Multi-level member access, named import member access, dynamic computed keys,
// and ESM -> CJS star re-export bridges must remain conservative.
export const twoLevel = deepNs.nested.sub;
export const fromNamed = namedObj.prop;
export const dynamicKey = dynNs[getKey()];
export const fromCjsStarBridge = cjsStarNs.fromCjsStarBridge;
