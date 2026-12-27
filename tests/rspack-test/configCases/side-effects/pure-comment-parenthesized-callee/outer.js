const record = name => (globalThis.pureCommentCallee ||= []).push(name);
const create = () => () => record("outer");
/* @__PURE__ */ (create())();
