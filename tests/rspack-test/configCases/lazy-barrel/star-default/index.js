import barrelDefault, { named } from "./barrel.js";

it("should not build export * targets when only default is requested from them", () => {
	expect(named).toBe("named");
	expect(barrelDefault).toBe(undefined);
});
