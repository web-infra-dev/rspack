const record = name => (globalThis.pureCommentCallee ||= []).push(name);
const run = () => record("identifier");
(/* @__PURE__ */ run)();
