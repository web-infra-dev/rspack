import { value } from "./dep";

export const read = () => value;
import.meta.webpackHot.accept("./dep");
---
import defer * as ns from "./dep";

export const read = () => ns.value;
import.meta.webpackHot.accept("./dep");
