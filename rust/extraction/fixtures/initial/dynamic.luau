local function dispatchLua(tbl, key)
    tbl[key]()
end
return dispatchLua
