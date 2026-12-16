local paths = {}

function paths.join(root, suffix)
    return root:gsub("[/\\]+$", "") .. "/" .. suffix
end

function paths.file_name(path)
    return path:gsub("\\", "/"):gsub("/+$", ""):match("([^/]+)$") or ""
end

function paths.child(name)
    return name ~= "" and name ~= "." and name ~= ".."
        and not name:find('[\\/:*?"<>|]') and not name:find("%c")
        and not name:find("[ .]$")
end

function paths.executable(root, value)
    local path = value:gsub("\\", "/")
    local base = root:gsub("\\", "/"):gsub("/+$", "") .. "/"
    if path:sub(1, #base):lower() == base:lower() then
        path = path:sub(#base + 1)
    end
    if path == "" or path:sub(1, 1) == "/" or path:find("//", 1, true)
        or path:sub(-4):lower() ~= ".exe" then return nil end
    for part in path:gmatch("[^/]+") do
        if not paths.child(part) then return nil end
    end
    return paths.join(root, path)
end

function paths.offer_executables(root, title, id)
    local offered = 0
    local folders = { "", "bin", "bin/x64", "bin/Win64", "Binaries/Win64" }
    for _, folder in ipairs(folders) do
        local directory = folder == "" and root or paths.join(root, folder)
        for _, name in ipairs(legion.list_files(directory)) do
            local lower = name:lower()
            if paths.child(name) and lower:sub(-4) == ".exe"
                and not lower:match("^unins") and not lower:match("^setup")
                and not lower:match("^vc_redist") and not lower:match("^crash")
                and not lower:match("^unitycrash") and not lower:match("^easyanticheat") then
                if legion.candidate(paths.join(directory, name), title, id) then
                    offered = offered + 1
                    if offered >= 8 then return end
                end
            end
        end
    end
end

return paths
