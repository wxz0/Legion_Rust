local steam = legion.include("lib/steam.lua")
local custom = legion.include("lib/custom_dir.lua")

return function(source)
    if source == "steam" then
        steam.scan()
    elseif source == "custom_dir" then
        custom.scan()
    end
end
