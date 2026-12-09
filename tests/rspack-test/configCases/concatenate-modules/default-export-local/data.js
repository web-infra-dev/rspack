const local = { calls: [] }
local.calls.push("left")
export default local;
["right"].forEach(value => local.calls.push(value))
