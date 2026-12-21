import { helper } from "./reexport";
import { value } from "./value";
import { namespace } from "./namespace";
import { emptyNamespace } from "./barrel";
import * as direct from "./direct-util";

it("should keep a re-exported import that is only destructured by an empty pattern", () => {
	const {} = helper;
	expect(globalThis.__rspack_empty_destructuring_reexport__).toBe(true);
	delete globalThis.__rspack_empty_destructuring_reexport__;
});

it("should keep an import that is only destructured by an empty pattern", () => {
	const {} = value;
});

it("should only keep the used exports of a re-exported namespace that is also destructured by an empty pattern", () => {
	const {} = namespace;
	expect(namespace.used).toBe(1);
	expect(globalThis.__rspack_empty_destructuring_namespace__).toBe(true);
	delete globalThis.__rspack_empty_destructuring_namespace__;
});

it("should evaluate a side-effects-free module whose re-exported namespace is only destructured by an empty pattern", () => {
	const {} = emptyNamespace;
	expect(globalThis.__rspack_empty_destructuring_reexported_util__).toBe("reexported");
	expect(globalThis.__rspack_empty_destructuring_barrel__).toBe(true);
	delete globalThis.__rspack_empty_destructuring_reexported_util__;
	delete globalThis.__rspack_empty_destructuring_barrel__;
});

it("should evaluate a side-effects-free module whose namespace is only destructured by an empty pattern", () => {
	const {} = direct;
	expect(globalThis.__rspack_empty_destructuring_direct_util__).toBe("direct");
	delete globalThis.__rspack_empty_destructuring_direct_util__;
});
