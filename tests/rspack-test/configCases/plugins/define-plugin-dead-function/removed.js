const debug = () => loadDebugTools();
function loadDebugTools() {
	return import("./missing-debug-tools");
}

export function run() {
	if (DEBUG) debug();
	return "run";
}

function trace() {
	return require("./missing-trace");
}

export function work(value) {
	if (!DEBUG) return value;
	trace();
	return value + 1;
}

function inspect() {
	return import("./missing-inspect");
}

function report() {
	return import("./missing-report");
}

export const logical = () => DEBUG && inspect();

export const conditional = () =>
	process.env.MODE === "development" ? report() : "prod";

function ping(n) {
	return n && pong(n - 1);
}

function pong(n) {
	return n ? ping(n - 1) : import("./missing-cycle");
}

export function start() {
	if (import.meta.env.DEV) ping(3);
	return "start";
}

function typed() {
	return import("./missing-typed");
}

export function typedCheck() {
	if (typeof DEBUG === "boolean" && DEBUG) typed();
	return "typed";
}

export function nested() {
	function inner() {
		return import("./missing-nested");
	}
	if (DEBUG) inner();
	return "nested";
}

function logInTest() {
	return import("./missing-log-in-test");
}

export function testOnly() {
	if (DEBUG && logInTest()) return "logged";
	return "quiet";
}

function chained() {
	return deeper();
}

function deeper() {
	return import("./missing-deeper");
}

export function chain() {
	return process.env.MODE !== "production" ? chained() : "chain";
}
