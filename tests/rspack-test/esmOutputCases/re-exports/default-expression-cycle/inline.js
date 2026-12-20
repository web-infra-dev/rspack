import snapshot from "self";
import { read } from "./read.js";
export { default } from "./constant.js";

export const early = read(() => snapshot);
