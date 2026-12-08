import fs from "fs";
import { effects } from "./effects";
import { value as calls } from "./calls";
import { value as shadowed } from "./shadowed";
import { value as math } from "./math";
import { value as argument } from "./arguments";
import { value as spread } from "./spread";
import { value as constructed } from "./constructed";
import { value as exported } from "./exported";
import { value as nested } from "./nested";
import { value as promise } from "./promise";
import { value as entries } from "./entries";
import { value as typed } from "./typed";
import { value as mapped } from "./mapped";
import { value as setIterable } from "./set-iterable";
import { value as mapSpread } from "./map-spread";
import { value as urlSearchParams } from "./url-search-params";
import { value as mathCustom } from "./math-custom";
import { value as innerGraph } from "./inner-graph";
import { value as patternDefault } from "./pattern-default";
import { value as patternKey } from "./pattern-key";
import { value as switchCase } from "./switch-case";
import { value as patternGetter } from "./pattern-getter";
import { value as patternIterator } from "./pattern-iterator";
import { value as patternNested } from "./pattern-nested";
import { value as patternArray } from "./pattern-array";
import { value as patternArrayDefault } from "./pattern-array-default";
import { value as patternArrayRest } from "./pattern-array-rest";
import { value as patternArraySpread } from "./pattern-array-spread";

const content = fs.readFileSync(__filename, "utf-8");

it("should treat calls to pure globals as side effect free", () => {
	expect(calls).toBe(42);
	expect(content).not.toContain("./calls" + ".js");
	expect(patternArray).toBe(42);
	expect(content).not.toContain("./pattern-array" + ".js");
});

it("should keep shadowed callees and impure arguments", () => {
	expect([
		shadowed,
		math,
		argument,
		spread,
		constructed,
		exported,
		nested
	]).toEqual([42, 42, 42, 42, 42, 42, 42]);
	for (const module of [
		"./shadowed",
		"./math",
		"./arguments",
		"./spread",
		"./constructed",
		"./exported",
		"./nested"
	]) {
		expect(content).toContain(module + ".js");
	}
});

it("should keep globals that run user code", () => {
	expect([
		promise,
		entries,
		typed,
		mapped,
		setIterable,
		mapSpread,
		urlSearchParams,
		mathCustom
	]).toEqual([42, 42, 42, 42, 42, 42, 42, 42]);
	for (const module of [
		"./promise",
		"./entries",
		"./typed",
		"./mapped",
		"./set-iterable",
		"./map-spread",
		"./url-search-params",
		"./math-custom"
	]) {
		expect(content).toContain(module + ".js");
	}
});

it("should keep destructuring declarations and switch case tests", () => {
	expect([
		patternDefault,
		patternKey,
		switchCase,
		patternGetter,
		patternIterator,
		patternNested,
		patternArrayDefault,
		patternArrayRest,
		patternArraySpread
	]).toEqual([42, 42, 42, 42, 42, 42, 42, 42, 42]);
	for (const module of [
		"./pattern-default",
		"./pattern-key",
		"./switch-case",
		"./pattern-getter",
		"./pattern-iterator",
		"./pattern-nested",
		"./pattern-array-default",
		"./pattern-array-rest",
		"./pattern-array-spread"
	]) {
		expect(content).toContain(module + ".js");
	}
});

it("should preserve all expected side effects including innerGraph", () => {
	expect(innerGraph()).toBe(42);
	expect(effects).toEqual([
		"shadowed",
		"math",
		"argument",
		"constructed",
		"exported",
		"nested",
		"promise",
		"entries",
		"typed",
		"mapped",
		"set-iterable",
		"map-spread",
		"url-search-params",
		"inner-graph",
		"pattern-default",
		"pattern-key",
		"switch-case",
		"pattern-getter",
		"pattern-iterator",
		"pattern-nested",
		"pattern-array-default",
		"pattern-array-rest",
		"pattern-array-spread"
	]);
});
