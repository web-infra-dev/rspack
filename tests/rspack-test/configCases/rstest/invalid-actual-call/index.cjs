const { rs } = require('@rstest/core');

module.exports = () => {
  rs.requireActual();
  rs.importActual('a', 'b');
};
