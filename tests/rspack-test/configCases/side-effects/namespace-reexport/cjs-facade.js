import * as cjsNs from "./cjs-getter.cjs";
import { value as directCjsValue } from "./cjs-getter.cjs";

export const unusedNamespaceCjs = cjsNs.value;
export const unusedDirectCjs = directCjsValue;
export const keepCjsFacadeAlive = "ok";
