import * as json from "./object.json" with { type: "json" };

export { json };
export * as flagged from "./flagged.cjs";
export const write = () => (json.x = 2);
