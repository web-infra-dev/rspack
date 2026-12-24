it("should evaluate basic constant expressions like webpack", () => {
	if (String(42) !== "42") require("./non-existent-module");
	if (Number("5") * 2 !== 10) require("./non-existent-module");
	if (Boolean(0) !== false) require("./non-existent-module");
	if ("abcdef".slice(1, 3) !== "bc") require("./non-existent-module");
	if ("abcdef".substr(2, 3) !== "cde") require("./non-existent-module");
	if ("abcdef".substring(1, 4) !== "bcd") require("./non-existent-module");
});

it("should respect local bindings that shadow global conversions", () => {
	function check(Number) {
		if (Number("2") === 1) return "matched";
		return "other";
	}
	expect(check(() => 1)).toBe("matched");
	expect(check(Number)).toBe("other");

	const Boolean = () => true;
	expect(Boolean(0) ? "yes" : "no").toBe("yes");
});

it("should respect a require binding that shadows String", () => {
	const String = require("./identity");
	expect(String(1) === 1 ? "number" : "string").toBe("number");
});

it("should evaluate bigint and arithmetic operators", () => {
	// BigInt addition
	if (1n + 2n !== 3n) require("./non-existent-module");

	// Numeric Mod
	if (5 % 2 !== 1) require("./non-existent-module");
	if (10 % 4 !== 2) require("./non-existent-module");

	// Unsigned right shift
	if (-1 >>> 0 !== 0xffffffff) require("./non-existent-module");
	if (1 >>> 0 !== 1) require("./non-existent-module");
});

it("should evaluate typeof and keep side effects for wrapped expressions", () => {
	let called = 0;
	function sideEffect() {
		called++;
		return "x";
	}

	if (typeof +1 !== "number") require("./non-existent-module");
	if (typeof ("a" + sideEffect()) !== "string") require("./non-existent-module");
	if (called !== 1) {
		throw new Error("sideEffect should be called exactly once");
	}
});

it("should align string methods and numeric folding with JavaScript semantics", () => {
	// UTF-16 string method indices and empty-needle indexOf
	if ("éééé".indexOf("x", 1) !== -1) require("./non-existent-module");
	if ("😀abcdef".indexOf("a") !== 2) require("./non-existent-module");
	if ("1234567".indexOf("", 7) !== 7) require("./non-existent-module");
	if ("😀abcdef".slice(2) !== "abcdef") require("./non-existent-module");
	if ("😀abcdef".slice(2, 4) !== "ab") require("./non-existent-module");
	if ("😀abcdef".substr(2, 3) !== "abc") require("./non-existent-module");
	if ("😀abcdef".substring(4, 2) !== "ab") require("./non-existent-module");
	expect("😀a".slice(1).length).toBe(2);

	// Unknown indexOf start, replace `$` substitutions, sticky regexes, and legacy regex on astral chars bail out to runtime
	const indexAt = start => ("1234567".indexOf("1", start) === 0 ? "yes" : "no");
	expect([indexAt(0), indexAt(1)]).toEqual(["yes", "no"]);
	expect("1234567".replace("1", "$&") === "1234567" ? "match" : "literal").toBe("match");
	expect("😀".replace(/./g, "x") === "xx" ? "utf16" : "codepoint").toBe("utf16");
	expect("ba".replace(/a/y, "x") === "ba" ? "sticky" : "unanchored").toBe("sticky");
	expect("ba".replace(/a/gy, "x") === "ba" ? "sticky" : "unanchored").toBe("sticky");

	// concat preserves argument side effects in both conditions and require()
	let effects = 0;
	expect(
		"123".concat(String([(effects++, 1)] === []), "") === "123false" ? "ok" : "bad"
	).toBe("ok");
	expect(require("./dep".concat(String([(effects++, 1)] === [])))).toBe("dep-false");
	expect(effects).toBe(2);

	// ToInt32 wrapping, UTF-16 relational comparison, and NaN/rounding-safe exponentiation
	if ((4294967296 | 0) !== 0) require("./non-existent-module");
	if (("4294967297" | 0) !== 1) require("./non-existent-module");
	if (!("\u{10000}xyz" < "\uE000")) require("./non-existent-module");
	if ((-1) ** (1 / 0) === 1) require("./non-existent-module");
	if ((-1) ** (1 / 0)) require("./non-existent-module");
	if ((-2) ** 0.5 === 0) require("./non-existent-module");
	if ((-2) ** 0.5) require("./non-existent-module");
	let base = 10;
	expect((10 ** -4 === 0.0001 ? "exact" : "approx")).toBe(
		base ** -4 === 0.0001 ? "exact" : "approx"
	);
});


