import * as json from "./object.json" with { type: "json" };

export { json };
export const write = () => (json.x = 2);
