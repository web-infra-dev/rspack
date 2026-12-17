const esm1 = require("./esm1");

expect(esm1.default).toBe("esm1");

it("Shouldn't eliminate hoisted function in current block scope", () => {
	expect(() => {
		funcDecl;
	}).not.toThrow();

	funcDecl();
	if (true) return;
	function funcDecl() {}
	import("./esm3").then(() => {
		expect(true).toBe(false);
	});
});

it("Shouldn't eliminate hoisted variable", () => {
	expect(() => {
		varDecl;
	}).not.toThrow();
	try {
		throw new Error();
	} catch (e) {
		return;
	}
	var varDecl = "foo";
	expect(true).toBe(false);
	import("./esm3").then(() => {
		expect(true).toBe(false);
	});
});

it("Shouldn't eliminate hoisted variable (more complex). From test/configCases/parsing/issue-4857/index.js", () => {
	expect(() => {
		a;
		b;
		c;
		d;
		e;
		f;
		g;
		h;
		i;
		j;
		k;
		l;
		m;
		n;
		o;
	}).not.toThrow();
	expect(() => {
		withVar;
	}).toThrow();
	try {
	} finally {
		return;
	}
	expect(true).toBe(false);
	var a,
		[, , b] = [],
		{ c, D: d, ["E"]: e = 2 } = {};
	var [{ ["_"]: f }, ...g] = [];
	do {
		switch (g) {
			default:
				var h;
				break;
		}
		loop: for (var i; ; ) for (var j in {}) for (var k of {}) break;
		try {
			var l;
		} catch (e) {
			var m;
		} finally {
			var n;
		}
		{
			var o;
		}
	} while (true);
	with (o) {
		var withVar;
	}
	import("./esm3").then(() => {
		expect(true).toBe(false);
	});
});

it("Should eliminate hoisted function in strict mode", () => {
	"use strict";
	expect(() => {
		funcDecl;
	}).toThrow();

	if (true) return;

	{
		function funcDecl() {}
		expect(true).toBe(false);
	}
});

it("Shouldn't eliminate hoisted function in sloppy mode", () => {
	expect(() => {
		funcDecl;
	}).not.toThrow();
	if (true) return;
	{
		function funcDecl() {}
		expect(true).toBe(false);
	}
});

it("should only hoist functions without a lexical conflict from a dead branch", () => {
	let value = 42;
	if (false) {
		function value() {}
		function hoisted() {}
	}
	expect(value).toBe(42);
	expect(hoisted).toBeUndefined();
});

it("should respect lexical bindings for functions in unbraced if branches", () => {
	let value = 42;
	if (false) function value() {}
	if (false) function hoisted() {}
	expect(value).toBe(42);
	expect(hoisted).toBeUndefined();
});

it("should keep async and generator functions block-scoped after return", () => {
	const asyncFn = 1;
	const generator = 2;
	const asyncGenerator = 3;

	function read() {
		return [asyncFn, generator, asyncGenerator];
		{
			async function asyncFn() {}
			function* generator() {}
			async function* asyncGenerator() {}
		}
	}

	expect(read()).toEqual([1, 2, 3]);
});

it("Shouldn't hoist const/let from dead for-of/for-in branch", () => {
	// Bug: const/let in for-of inside if(false) was incorrectly hoisted as var,
	// causing a duplicate declaration with any outer let/const of the same name.
	let output = "start";
	if (false) {
		for (const output of [1, 2, 3]) {
			console.log(output);
		}
	}
	expect(output).toBe("start");
});

it("Shouldn't hoist const/let from dead for-in branch", () => {
	let key = "start";
	if (false) {
		for (const key in { a: 1 }) {
			console.log(key);
		}
	}
	expect(key).toBe("start");
});

it("Shouldn't eliminate statements after a do-while loop whose body ends in throw (#15617)", () => {
	let afterCalled = false;
	const f = (x, c) => {
		do {
			if (x()) break;
			throw new Error("e");
		} while (c());
		afterCalled = true;
		return "done";
	};
	expect(
		f(
			() => true,
			() => false
		)
	).toBe("done");
	expect(afterCalled).toBe(true);

	const g = (x, c) => {
		let i = 0;
		do {
			if (x(i++)) continue;
			throw new Error("e");
		} while (c(i));
		afterCalled = "g";
		return "done";
	};
	expect(
		g(
			() => true,
			i => i < 2
		)
	).toBe("done");
	expect(afterCalled).toBe("g");

	const h = x => {
		do {
			if (x()) break;
			return 1;
		} while (false);
		return 2;
	};
	expect(h(() => true)).toBe(2);
	expect(h(() => false)).toBe(1);
});

if (true) {
	return;
}
// We won't terminate in top level scope although it won't run.
require("./esm2");
