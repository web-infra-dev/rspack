import { foo as fooBefore } from "./before/barrel.js";
import { foo as fooNamedBefore } from "./before/side-effect-named.js";
import { foo as fooStarBefore } from "./before/side-effect-star.js";
import { local as localAfter } from "./after/barrel.js";
import { local as localNamedAfter } from "./after/side-effect-named.js";
import { local as localStarAfter } from "./after/side-effect-star.js";
import { read as readAfter } from "./after/consumer.js";

it("should keep re-exports working whether they are requested before or after the barrel is built", () => {
	expect([fooBefore(), fooNamedBefore(), fooStarBefore()]).toEqual([
		"foo",
		"foo",
		"foo"
	]);
	expect([localAfter(), localNamedAfter(), localStarAfter()]).toEqual([
		"local",
		"local",
		"local"
	]);
	expect(readAfter()).toEqual(["foo", "foo", "foo"]);
});
