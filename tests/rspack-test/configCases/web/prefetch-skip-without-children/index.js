function countSyncPromiseAll(fn) {
	const origPromiseAll = Promise.all;
	let calls = 0;
	Promise.all = function (...args) {
		calls++;
		return origPromiseAll.apply(this, args);
	};
	try {
		const result = fn();
		return { result, calls };
	} finally {
		Promise.all = origPromiseAll;
	}
}

it("should skip Promise.all in prefetch handler when chunk has no prefetched children", async () => {
	const plainRun = countSyncPromiseAll(() =>
		import(/* webpackChunkName: "plain" */ "./plain")
	);
	const plain = await plainRun.result;
	expect(plain.value).toBe("plain");
	expect(plainRun.calls).toBe(1);

	const parentRun = countSyncPromiseAll(() =>
		import(/* webpackChunkName: "parent" */ "./parent")
	);
	const parent = await parentRun.result;
	expect(typeof parent.default).toBe("function");
	expect(parentRun.calls).toBe(2);

	const prefetchLinks = Array.from(document.getElementsByTagName("link")).filter(
		link => link.rel === "prefetch"
	);
	expect(prefetchLinks.some(link => link.href.endsWith("child.js"))).toBe(true);
});
