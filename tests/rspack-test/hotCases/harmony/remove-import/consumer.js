import { value } from "./dep";

export const current = value;
import.meta.webpackHot.accept("./dep");
---
export let current = require("./dep").value;
import.meta.webpackHot.accept("./dep", () => {
	current = require("./dep").value;
});
