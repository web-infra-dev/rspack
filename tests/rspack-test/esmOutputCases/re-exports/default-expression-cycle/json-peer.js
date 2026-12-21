import snapshot from "json-entry";
import { read } from "./read.js";
export const early = read(() => snapshot);
