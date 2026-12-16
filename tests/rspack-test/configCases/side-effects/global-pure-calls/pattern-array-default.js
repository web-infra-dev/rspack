import { effects } from "./effects";

export * from "./value";

const [boxed = effects.push("pattern-array-default")] = [];
