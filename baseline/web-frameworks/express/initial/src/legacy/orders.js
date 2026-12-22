exports.listOrders = function (req, res) { res.json([]); };
function cancelOrder(req, res) { res.end(); }
exports.cancelOrder = cancelOrder;
