import { callee } from "./callee"
export * from "./callee"
export function run() {
	"use strict"
	callee()
	return callee();
}
