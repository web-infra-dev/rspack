import { helper, plain } from "./barrel";
import * as thenNamespace from "./then-namespace";

it("should keep the then export of a re-exported namespace that is awaited before an empty pattern", async () => {
	await expect((async () => {
		const {} = await helper;
	})()).rejects.toThrow(TypeError);
	expect(globalThis.__rspack_awaited_destructuring_barrel__).toBe(true);
	delete globalThis.__rspack_awaited_destructuring_barrel__;
});

it("should keep the then export of a namespace that is awaited before a pattern", async () => {
	await expect((async () => {
		const { value } = await thenNamespace;
	})()).rejects.toThrow(TypeError);
});

it("should only keep the used exports of an awaited namespace without a then export", async () => {
	const {} = await plain;
	expect(plain.used).toBe("used");
});
