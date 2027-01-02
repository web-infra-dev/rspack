const record = name => (globalThis.pureCommentCallee ||= []).push(name);
const create = () => () => record("exported");
export const unused = (/* @__PURE__ */ create())();
