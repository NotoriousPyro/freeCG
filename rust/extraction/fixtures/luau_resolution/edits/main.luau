local m = require(script.Parent.math)
local label = "é⚽🚀"
local function later(suffix)
    return require("math" .. suffix)
end
return m.double(7) .. label
