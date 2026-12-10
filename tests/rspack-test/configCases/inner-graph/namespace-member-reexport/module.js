import * as internal from "./internal";
import * as deepNs from "./two-level";
import { namedObj } from "./named";
import * as dynNs from "./dynamic";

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

export class PureClass extends internal.BaseClass {
	static prop = internal.staticProp;
}

export default internal.defaultExport;

// Multi-level member access, named import member access, and dynamic computed keys
// must remain conservative.
export const twoLevel = deepNs.nested.sub;
export const fromNamed = namedObj.prop;
export const dynamicKey = dynNs[getKey()];
