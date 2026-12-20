import snapshot from "namespace-entry";
import { read } from "./read.js";

export const early = read(() => snapshot);
