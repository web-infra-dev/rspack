it("should set options on every module matched by a global regexp", function () {
	expect(require("./loader.mjs!./a.txt")).toEqual({ txtfile: true });
	expect(require("./loader.mjs!./b.txt")).toEqual({ txtfile: true });
	expect(require("./loader.mjs!./c.txt")).toEqual({ txtfile: true });
	expect(require("./loader.mjs!./d.txt")).toEqual({ txtfile: true });
});
