const record = name => (globalThis.pureCommentCallee ||= []).push(name);
const create = () => () => record("both");
/* @__PURE__ */ (/* @__PURE__ */ create())();
