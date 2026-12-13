export const ready = new Promise((resolve) => {
  require(['module'], (currentModule) => resolve(currentModule.exports));
});
