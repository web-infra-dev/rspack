import * as use from "./use";
import * as writeOnly from "./write-only";

const required = [
	require("./lib"),
	require("./barrel"),
	require("./star"),
	require("./eval-module"),
	require("./cycle-a"),
	require("./cycle-barrel")
];
const fs = require("fs");
const path = require("path");
const source = fs.readFileSync(__filename, "utf-8");
const asyncSource = fs.readFileSync(
	path.join(path.dirname(__filename), `async.${path.basename(__filename)}`),
	"utf-8"
);

const captures = (code, module, name) => {
	const declaration = new RegExp(
		`var ([\\w$]*${module}[\\w$]*_${name}) = [\\w$]*${module}[\\w$]*(?:/\\* \\.${name} \\*/)?(?:\\.[\\w$]+|\\["[\\w$]+"\\]);`
	).exec(code);
	return declaration ? code.split(declaration[1]).length - 2 : 0;
};

it("should keep the values and receivers of imported bindings", () => {
	const { ns, object, barrel, nested } = use.objects;
	expect(required.length).toBe(6);
	expect(ns).toBe(required[0]);
	expect(use.readConstants()).toEqual([
		"fn",
		"lib",
		"value",
		"fn",
		"fn",
		"object"
	]);
	expect(use.readReexports()).toEqual(["fn", "star", "star"]);
	expect(use.readIn()).toEqual([true, true]);
	expect(use.readCycles()).toEqual(["b", "a"]);

	const receivers = use.readReceivers();
	const expected = [
		undefined,
		ns,
		ns,
		undefined,
		ns,
		object,
		object,
		barrel,
		nested
	];
	expect(receivers.length).toBe(expected.length);
	expected.forEach((receiver, index) => {
		expect(receivers[index] === receiver).toBe(true);
	});
});

it("should keep live bindings live", () => {
	expect(use.readLive()).toEqual([
		[0, 0, 0, 0],
		[1, 1, 1, 1]
	]);
});

it("should keep writes to imports as namespace writes", () => {
	for (const write of [use.writeImport, use.writeNamespace, writeOnly.write]) {
		expect(write.toString()).toMatch(/[\w$]\.[\w$]+(?: \/\*.*?\*\/)? = null/);
	}
	expect(writeOnly.read()[0]).toBe("star");
	expect(use.readConstants()[2]).toBe("value");
});

it("should keep imports of an async module", async () => {
	const { read } = await import(/* webpackChunkName: "async" */ "./async-use");
	expect(read()).toEqual([undefined, undefined, undefined, undefined, 1]);
});

it("should read repeatedly used constant exports only once", () => {
	const { object } = use.objects;
	const reads = use.repeatReads().flat();
	expect(reads.slice(0, 15).every(value => value === object)).toBe(true);
	expect(reads.slice(15, 35).every(Lib => new Lib().name === "lib")).toBe(true);
	expect(reads.slice(35).every(star => star() === "star")).toBe(true);
	expect(use.repeatCalls().every(value => value === undefined)).toBe(true);
	for (const [module, name, uses] of [
		["lib", "default", 21],
		["lib", "object", 21],
		["lib", "receiver", 5],
		["barrel", "reexportedReceiver", 4],
		["barrel", "star", 22],
		["star", "starReceiver", 4]
	]) {
		expect([module, name, captures(source, module, name)]).toEqual([
			module,
			name,
			uses
		]);
	}
	expect(captures(asyncSource, "async_lib", "asyncReceiver")).toBe(4);
});

it("should keep reading exports that are rarely used, not constant or circular", () => {
	expect(use.repeatUncapturable().length).toBe(16);
	expect(use.readFew()).toEqual([undefined, undefined, undefined]);
	expect(writeOnly.readWritten().flat().length).toBe(20);
	for (const [module, name] of [
		["lib", "few"],
		["lib", "live"],
		["barrel", "nested"],
		["eval_module", "evalUpdate"],
		["cycle_a", "usesCycleB"],
		["star", "star"]
	]) {
		expect([module, name, captures(source, module, name)]).toEqual([
			module,
			name,
			0
		]);
	}
	expect(captures(asyncSource, "async_lib", "asyncLive")).toBe(0);
});
