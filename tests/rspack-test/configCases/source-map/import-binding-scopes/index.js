import addDefault, { settings as config, value as aliased } from "./lib";
import * as namespace from "./lib";
import { swapped } from "./swapped-imports";
import { results } from "./fragmented";
import { fromHelper, readOuter } from "./helper";
import { fromTs } from "./typed.ts";
import { fromJsx } from "./jsx-entry.js";
import { result as fromOriginal } from "./shared-source.js";
import { result as fromVariant } from "./shared-variant.js";
import { settings as jsonSettings, preserved as jsonPreserved } from "./settings.json";
import { beforeWrap } from "./wrapped-entry.js";

const fs = require("fs");
const base64 = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const own = aliased + 1;

function decodeVlq(digits) {
	const values = [];
	let value = 0;
	let factor = 1;
	for (const char of digits) {
		const digit = base64.indexOf(char);
		expect(digit).toBeGreaterThanOrEqual(0);
		value += (digit & 31) * factor;
		if (digit & 32) {
			factor *= 32;
		} else {
			values.push(value);
			value = 0;
			factor = 1;
		}
	}
	expect(factor).toBe(1);
	return values;
}

function signed(value) {
	return value % 2 === 0 ? value / 2 : -(value >> 1);
}

function decodeBindings(map) {
	const bindings = new Map();
	const generatedRanges = [];
	for (const ranges of map.ranges) {
		let source = 0;
		let line = 0;
		let column = 0;
		let start;
		for (const item of ranges.split(",")) {
			if (item[0] === "E") {
				const [flags, ...fields] = decodeVlq(item.slice(1));
				expect(flags & 2).toBe(2);
				if (flags & 1) {
					line += fields.shift();
					column = fields.shift();
				} else {
					column += fields.shift();
				}
				start = [line, column];
				source += signed(fields[0]);
				expect(fields.at(-1)).toBe(0);
			}
			if (item[0] === "F") {
				const [delta, nextColumn] = decodeVlq(item.slice(1));
				if (nextColumn === undefined) {
					column += delta;
				} else {
					line += delta;
					column = nextColumn;
				}
				generatedRanges.push({ start, end: [line, column] });
			}
			if (item[0] === "G") {
				const items = map.scopes[source].split(",");
				expect(items[0]).toMatch(/^BCAA/);
				expect(map.names[signed(decodeVlq(items[0].slice(4))[0])]).toBe("Module");
				expect(items[1][0]).toBe("D");
				expect(items[2][0]).toBe("C");
				let name = 0;
				const variables = decodeVlq(items[1].slice(1)).map(delta => {
					name += signed(delta);
					return map.names[name];
				});
				const expressions = decodeVlq(item.slice(1)).map(index => map.names[index - 1]);
				expect(expressions).toHaveLength(variables.length);
				bindings.set(map.sources[source], Object.fromEntries(
					variables.map((variable, i) => [variable, expressions[i]])
				));
			}
		}
	}
	return { bindings, generatedRanges };
}

function shadow() {
	const aliased = "shadowed";
	debugger;
	return aliased;
}

function hasScopeAt(ranges, line, column) {
	expect(line).toBeGreaterThanOrEqual(0);
	expect(column).toBeGreaterThanOrEqual(0);
	return ranges.some(({ start, end }) =>
		(start[0] < line || start[0] === line && start[1] <= column)
		&& (end[0] > line || end[0] === line && end[1] > column)
	);
}

it("maps original ESM import names to their generated bindings", () => {
	expect(addDefault(aliased)).toBe(42);
	expect(namespace.value).toBe(21);
	expect(fromHelper).toBe(21);
	expect(readOuter()).toBe("undefined");
	expect(swapped).toEqual([21, 4300, 200]);
	expect(results).toHaveLength(120);
	expect(fromTs).toBe(21);
	expect(fromJsx).toBe(21);
	expect(fromOriginal).toBe(21);
	expect(fromVariant).toBe(200);
	expect(own).toBe(22);
	expect(config.port).toBe(4300);
	expect(jsonSettings.port).toBe(4400);
	expect(jsonPreserved).toEqual({ enabled: true });
	expect(beforeWrap).toBe(22);
	expect(globalThis.wrappedResult).toBe(23);
	expect(shadow()).toBe("shadowed");

	const bundle = fs.readFileSync(__filename, "utf8");
	const maps = CONFIG_INDEX === 1 || CONFIG_INDEX === 2
		? [...bundle.matchAll(/sourceMappingURL=data:application\/json;charset=utf-8;base64,([\w+/=]+)/g)]
			.map(match => JSON.parse(Buffer.from(match[1], "base64").toString("utf8")))
		: [JSON.parse(fs.readFileSync(__filename + ".map", "utf8"))];
	expect(maps.length).toBeGreaterThan(0);

	const bindings = new Map();
	for (const map of maps) {
		if (CONFIG_INDEX === 1) expect(map.sourcesContent).toBeUndefined();
		if (!map.scopes) {
			expect(map.ranges).toBeUndefined();
			continue;
		}
		expect(map.scopes).toHaveLength(map.sources.length);
		const decoded = decodeBindings(map);
		for (const [source, values] of decoded.bindings) bindings.set(source, values);
		if (CONFIG_INDEX === 0) {
			const lines = bundle.split("\n");
			const shadowLine = lines.findIndex(line => line.includes('const aliased = "shadowed";')) + 1;
			expect(lines[shadowLine]).toMatch(/^\s*debugger;/);
			expect(hasScopeAt(decoded.generatedRanges, shadowLine, lines[shadowLine].indexOf("debugger"))).toBe(false);
			const wrappedLine = lines.findIndex(line => line.trim() === "globalThis.wrappedResult = wrappedValue;") + 1;
			expect(lines[wrappedLine]).toMatch(/^\s*debugger;/);
			expect(hasScopeAt(decoded.generatedRanges, wrappedLine, lines[wrappedLine].indexOf("debugger"))).toBe(false);
			const footerLine = lines.findIndex(line => line.trimStart().startsWith("{ const onlyFooter = 60;"));
			expect(hasScopeAt(decoded.generatedRanges, footerLine, lines[footerLine]?.indexOf("debugger"))).toBe(false);
			expect(globalThis.scopeFooterValue).toBe(60);
		}
	}
	if (CONFIG_INDEX === 4 || CONFIG_INDEX === 6) {
		expect(bindings.size).toBe(0);
		return;
	}
	const entry = [...bindings].find(([source]) => source.split("?")[0].endsWith("/index.js"))?.[1];
	const helper = [...bindings].find(([source]) => source.split("?")[0].endsWith("/helper.js"))?.[1];
	const typed = [...bindings].find(([source]) => source.split("?")[0].endsWith("/typed.ts"))?.[1];
	const jsx = [...bindings].find(([source]) => source.split("?")[0].endsWith("/jsx-entry.js"))?.[1];
	const wrapped = [...bindings].find(([source]) => source.split("?")[0].endsWith("/wrapped-entry.js"))?.[1];
	expect(entry).toBeDefined();
	const fragmented = maps.flatMap(map => map.sources).find(source => source.split("?")[0].endsWith("/fragmented.js"));
	expect(fragmented).toBeDefined();
	expect(bindings.has(fragmented)).toBe(false);
	const swappedBindings = [...bindings].find(([source]) => source.split("?")[0].endsWith("/swapped-imports.js"))?.[1];
	if (CONFIG_INDEX === 5) {
		expect(entry.own).toBe("own");
		expect(bundle).toMatch(/const own = /);
	} else {
		expect(swappedBindings?.aaa).toMatch(/\.value$/);
		expect(swappedBindings?.bbb).toMatch(/\.settings$/);
		expect(swappedBindings?.other).toMatch(/\.value$/);
		expect(swappedBindings.other).not.toBe(swappedBindings.aaa);
	}
	expect(typed?.typedValue).toBeDefined();
	expect(jsx?.jsxValue).toBeDefined();
	expect(wrapped?.wrappedAlias).toBeDefined();
	expect(entry.jsonPreserved).toBeDefined();
	if (CONFIG_INDEX !== 2) {
		const shared = maps.flatMap(map => map.sources).filter(
			source => source.split("?")[0].endsWith("/shared-source.js")
		);
		expect(shared).toHaveLength(1);
		expect(bindings.has(shared[0])).toBe(false);
	}
	if (CONFIG_INDEX === 5) {
		expect(entry.namespace).toBeUndefined();
		expect(entry.jsonSettings).toBeUndefined();
		expect(entry.aliased).toMatch(/\/\* \.value \*\/\./);
		return;
	}
	expect(entry.namespace).toMatch(/^[\w$]+$/);
	expect(entry.aliased).toBe(`${entry.namespace}.value`);
	expect(entry.addDefault).toBe(`${entry.namespace}["default"]`);
	expect(entry.config).toBe(`${entry.namespace}.settings`);
	expect(entry.own).toBe("own");
	expect(entry.jsonSettings).toMatch(/\.settings$/);
	expect(helper?.fromLib).toMatch(/\.value$/);
	const code = CONFIG_INDEX === 2 ? bundle.replaceAll('\\"', '"') : bundle;
	for (const expression of [entry.namespace, entry.aliased, entry.addDefault, entry.config]) {
		expect(code).toContain(expression);
	}
});

debugger;
