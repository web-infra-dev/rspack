const record = name => (globalThis.pureCommentCallee ||= []).push(name);
const create = () => () => record("call");
(/* @__PURE__ */ create())();
