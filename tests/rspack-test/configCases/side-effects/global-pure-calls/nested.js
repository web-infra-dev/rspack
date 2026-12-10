import { effects } from "./effects";

export * from "./value";

export const nested = { boxed: [Object(effects.push("nested"))] };
