it("sets fetchpriority on the asynchronously loaded stylesheet", async () => {
	const loaded = import(/* webpackFetchPriority: "high" */ "./style.css");
	const [link] = document.getElementsByTagName("link");
	expect(link.rel).toBe("stylesheet");
	expect(link.getAttribute("fetchpriority")).toBe("high");
	await loaded;
});
