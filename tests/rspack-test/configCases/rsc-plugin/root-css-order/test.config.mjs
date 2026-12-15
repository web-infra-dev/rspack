export default {
  checkCache({ compilerIndex, namespace, cold, restored }) {
    // A second round replaces the temporary client entry after discovering Inner.
    return (
      compilerIndex === 1 &&
      namespace === '|Compilation/modules' &&
      restored.misses <= 1 &&
      restored.reused === restored.hits &&
      restored.reused === cold?.stores
    );
  },
};
