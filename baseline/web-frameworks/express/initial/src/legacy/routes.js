const orders = require('./orders');
const { cancelOrder } = require('./orders');
module.exports = function (app) {
  app.get('/orders', orders.listOrders);
  app.post('/orders/cancel', cancelOrder);
  app.get('/orders/sum', function (req, res) { res.json(orders.listOrders()); });
};
