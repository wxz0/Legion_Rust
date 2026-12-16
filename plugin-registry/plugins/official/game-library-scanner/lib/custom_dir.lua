local custom = {}

function custom.scan()
    local visited = 0
    local function walk(directory, depth)
        if depth > 3 or visited >= 96 then
            return
        end
        visited = visited + 1
        for _, name in ipairs(legion.list_files(directory)) do
            local path = directory .. "/" .. name
            local lower = name:lower()
            if lower:match("%.exe$") then
                if not lower:match("^unins") and not lower:match("setup") and not lower:match("redist") then
                    legion.candidate(path, name:sub(1, -5))
                end
            elseif not lower:find(".", 1, true) then
                walk(path, depth + 1)
            end
        end
    end
    for _, directory in ipairs(legion.roots()) do
        walk(directory, 0)
    end
end

return custom
