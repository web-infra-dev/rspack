it("should set fetchPriority", () => {
	expect(import(/* webpackFetchPriority: "high" */ "./a")).toBeDefined();
	expect(document.head.children).toHaveLength(4);
	const script1 = document.head.children[2];
	expect(script1.getAttribute("fetchpriority")).toBe("high");

	import(/* webpackFetchPriority: "low" */ "./b");
	expect(document.head.children).toHaveLength(5);
	const script2 = document.head.children[4];
	expect(script2.getAttribute("fetchpriority")).toBe("low");

	import(/* webpackFetchPriority: "low" */ "./c");
	expect(document.head.children).toHaveLength(6);
	const script3 = document.head.children[5];
	expect(script3.getAttribute("fetchpriority")).toBe("low");

	import(/* webpackPrefetch: 20, webpackFetchPriority: "auto" */ "./c");

	import("./d")
	expect(document.head.children).toHaveLength(7);
	const script4 = document.head.children[6];
	expect(script4.getAttribute("fetchpriority")).toBeFalsy();

	import(/* webpackPrefetch: -20 */ "./d3");
	expect(document.head.children).toHaveLength(8);
	const script5 = document.head.children[7];
	expect(script5.getAttribute("fetchpriority")).toBeFalsy();

	const condition = true;

	if (!condition) {
		import(/* webpackFetchPriority: "high", webpackChunkName: "one" */ "./e");
		expect(document.head.children).toHaveLength(9);
		const script6 = document.head.children[8];
		expect(script6.getAttribute("fetchpriority")).toBe("high");
	} else {
		import(/* webpackFetchPriority: "low", webpackChunkName: "two" */ "./e");
		expect(document.head.children).toHaveLength(9);
		const script6 = document.head.children[8];
		expect(script6.getAttribute("fetchpriority")).toBe("low");
	}
});
