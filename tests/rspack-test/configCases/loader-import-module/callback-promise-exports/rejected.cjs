const rejected = Promise.reject(new Error('exported-rejection'));
rejected.catch(() => {});

module.exports = rejected;
