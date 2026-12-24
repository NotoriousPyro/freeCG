local parcel = require("parcel")

local function send()
  return parcel.weigh_parcel(2)
end

return send
