import snapshot from "external-entry";
import { read } from "./read.js";
export const early = read(() => snapshot);
