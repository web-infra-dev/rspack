import { read } from "./reader";

globalThis.captureConstantImportsDependency = 1;
export const dependency = () => read;
