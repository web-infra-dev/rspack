import { a } from "./dep";

export * as inner from "./dep";
export * as json from "./object.json" with { type: "json" };
export { json as reexportedJson } from "./strict-json.mjs";
export const read = () => a;

// Tree shaking must remove both halves of the rewritten assignment.
export function unused() {
	a ||= 3;
}
