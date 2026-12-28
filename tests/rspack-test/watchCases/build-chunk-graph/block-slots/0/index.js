import { load, value } from "./route";

it("uses the current target of each async block", async () => {
	expect(value).toBe(WATCH_STEP === "0" ? 0 : 1);
	const modules = await load();
	expect(modules.map(m => m.default)).toEqual(
		Number(WATCH_STEP) < 2 ? ["a", "b"] : ["b", "a"]
	);
});
