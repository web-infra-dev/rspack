globalThis.run = function () {
	try {
		return globalThis.work();
	} catch (unusedErr) {
		console.log("err");
		return null;
	}
};
