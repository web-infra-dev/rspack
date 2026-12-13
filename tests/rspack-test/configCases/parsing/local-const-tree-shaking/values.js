export const a = "a";
export const obj = { nested: { value: 123 } };
export * as dynamic from "./camera?dynamic";
export const b = "b";
export { a as "true", b as "12345678", a as "null", b as "undefined", a as "\uFFFD" };
export const Unused = "unused";
export const unusedUsed = __webpack_exports_info__.Unused.used;

const n = 1n;
const original = String.prototype.slice;
String.prototype.slice = () => "yes";
export const runtimeKey = (typeof n).slice(0);
String.prototype.slice = original;
