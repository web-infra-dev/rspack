import "./calls";

const source = require("fs").readFileSync(__filename, "utf-8");
const access = (module, name) =>
	`[\\w$]*${module}[\\w$]*(?:\\.${name}|\\[${JSON.stringify(name).replace(/"/g, '\\"')}\\])`;
const bareCall = (module, name) =>
	new RegExp(`(?<![\\w$,])${access(module, name)}\\(`);
const wrappedCall = (module, name) =>
	new RegExp(`\\(0,\\s*${access(module, name)}\\)\\(`);

it("should drop the indirect call wrapper only for this-free CommonJS exports", () => {
	for (const [module, name] of [
		["functions", "plainFunction"],
		["functions", "arrowFunction"],
		["functions", "nestedFunctionThis"],
		["functions", "localFunction"],
		["functions", "localVar"],
		["functions", "moduleExportsFunction"],
		["functions", "typeScriptHeader"],
		// With concatenateModules, the re-export is rendered as the target export.
		["(?:reexport|functions)", "(?:reexportedPlain|plainFunction)"],
		["react_like", "useState"],
		["react_like", "jsx"]
	]) {
		expect(source).toMatch(bareCall(module, name));
		expect(source).not.toMatch(wrappedCall(module, name));
	}
	for (const [module, name] of [
		["functions", "usesThis"],
		["functions", "nestedArrowThis"],
		["functions", "localThis"],
		["functions", "reassignedLocal"],
		["functions", "assignedTwice"],
		["functions", "destructured"],
		["functions", "definedAgain"],
		["functions", "writtenByMethod"],
		["escaped", "escapedFunction"],
		["eval_module", "evalNeighbor"],
		["annex_b", "annexB"],
		["(?:reexport|functions)", "(?:reexportedThis|usesThis)"]
	]) {
		expect(source).toMatch(wrappedCall(module, name));
		expect(source).not.toMatch(bareCall(module, name));
	}
});
