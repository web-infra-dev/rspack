import { record } from "./dependency";
const create = callback => () => callback("dependency");
export const unused = (/* @__PURE__ */ create(record))();
export const used = () => 1;
