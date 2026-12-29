import data from "./data.json";

it("should mangle a computed key, its parent and its siblings", () => {
	let count = 0;
	const {
		[(count++ && false) || "parentName"]: {
			[process.env.NODE_ENV === "production" ? "firstName" : "name"]: first,
			lastName: last
		}
	} = data;

	expect([first, last, count]).toEqual(["Ann", "Lee", 1]);

	const source = require("fs").readFileSync(__filename, "utf-8");
	expect(source.match(/JSON\.parse\('(.*?)'\)/)?.[1] ?? source).not.toMatch(/(parent|first|last)[N]ame/);
});
