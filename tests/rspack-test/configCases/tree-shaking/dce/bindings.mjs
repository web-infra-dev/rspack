export function bindings() {
  function shadow() { return 'outer unused'; }
  const early = beforeDeclaration();
  function beforeDeclaration() { return 1; }
  function asCallback() { return 2; }
  function returned() { return 3; }
  function inner() {
    function shadow() { return 4; }
    return shadow();
  }
  return [early, [0].map(asCallback)[0], returned, inner()];
}

export function excluded() {
  {
    function inBlock() {}
  }
  async function asyncLocal() {}
  function* generatorLocal() {}
  function duplicate() {}
  function duplicate() {}
  function recursive() { recursive(); }
}
