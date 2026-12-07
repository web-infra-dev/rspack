it("exposes the HMR and fetch priority arguments to createLink without HMR", async () => {
	const loaded = import(/* webpackFetchPriority: "high" */ "./style.css");
	const [link] = document.getElementsByTagName("link");
	expect(link.getAttribute("data-loader-args")).toBe(":high");
	await loaded;
});
