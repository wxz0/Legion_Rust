local sources = {
    steam = "lib/steam.lua",
    epic = "lib/epic.lua",
    ea = "lib/ea.lua",
    ubisoft = "lib/ubisoft.lua",
    custom_dir = "lib/custom_dir.lua",
}

return function(source)
    local module = sources[source]
    if module then legion.include(module).scan() end
end
