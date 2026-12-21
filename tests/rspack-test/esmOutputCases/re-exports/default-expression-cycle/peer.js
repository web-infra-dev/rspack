import snapshot, { value } from "entry";
import { read } from "./read.js";

export const early = [read(() => snapshot), value];
