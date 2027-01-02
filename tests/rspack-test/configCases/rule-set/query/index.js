it("should match rule with resource query", function () {
	var a1 = require("./a");
	expect(a1).toEqual(["a"]);
	var a2 = require("./a?loader");
	expect(a2).toEqual(["a", "?query"]);
	var a3 = require("./a?other");
	expect(a3).toEqual(["a"]);
	var a4 = require('data:application/node,module.exports = ["a"];');
	expect(a4).toEqual(["a"]);
});

it("should distinguish missing queries from explicit queries across modules", () => {
	expect(require("./a#empty1")).toEqual(["a", "?empty"]);
	expect(require("./a?other#empty1")).toEqual(["a"]);
	expect(require("./a#empty2")).toEqual(["a", "?empty"]);
});

it("should match a complete path segment after a partial match", () => {
	expect(require("./a?/srcsrc/src/file")).toEqual(["a", "?segment"]);
	expect(require("./a?/src2\\src/file")).toEqual(["a", "?segment"]);
	expect(require("./a?/src2/not-src/file")).toEqual(["a"]);
	expect(require("./a?/src")).toEqual(["a"]);
});

it("distinguishes a missing mimetype from an empty query in logical conditions", function () {
	expect(require("./a#logical")).toEqual(["a", "?logical"]);
	expect(require("./a?other#logical")).toEqual(["a"]);
});
