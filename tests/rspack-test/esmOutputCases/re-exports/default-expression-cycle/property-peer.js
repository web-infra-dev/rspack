import snapshot from "property-entry";
import { read } from "./read.js";

export const early = read(() => snapshot);
