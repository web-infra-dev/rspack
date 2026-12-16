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
		["react_like", "jsx"],
		["(?:named_reexport|named_target)", "(?:namedReexport|namedTarget)"],
		["written_by_method", "untouchedByMethod"],
		["written_by_method", "writtenByMethod"],
		["named_forward_written", "namedForwardWritten"],
		["required_elsewhere", "requiredElsewhere"],
		["namespace_imported", "namespaceImported"]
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
		["functions", "definedAgain"],
		["destructured", "destructured"],
		["destructured", "destructuredNeighbor"],
		["written_internally", "writtenInternally"],
		["getter_write", "viaGetter"],
		["escaped", "escapedFunction"],
		["eval_module", "evalNeighbor"],
		["annex_b", "annexB"],
		["(?:reexport|functions)", "(?:reexportedThis|usesThis)"],
		["same_file_overwrite", "sameFileOverwrite"],
		["module_exports_overwrite", "moduleExportsOverwrite"],
		["object_assign_overwrite", "objectAssignOverwrite"],
		["local_then_forward", "localThenForward"],
		["replaced_by_forward", "replacedByForward"],
		["functions", "assignedTwiceThisFree"],
		["forwarded_through_this", "forwardedThroughThis"],
		["(?:reexport_overwrite|same_file_overwrite)", "(?:reexportedOverwrite|sameFileOverwrite)"],
		["sub_forward_overwrite", "subForwardOverwrite"],
		["conditional_sub_forward", "conditionalSubForward"],
		["conditional_forward", "conditionalForward"],
		["conditional_forward_inherited", "toString"],
		["nested_ns_overwrite", "nestedNsOverwrite"],
		["nested_ns_prop_overwrite", "nestedNsProp"],
		["descriptor_accessor", "viaDescriptorAccessor"],
		["descriptor_proto", "viaDescriptorProto"]
	]) {
		expect(source).toMatch(wrappedCall(module, name));
		expect(source).not.toMatch(bareCall(module, name));
	}
});
