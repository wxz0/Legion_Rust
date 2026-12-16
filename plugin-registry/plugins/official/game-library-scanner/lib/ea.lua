local paths = legion.include("lib/paths.lua")

local function scan_install(directory)
    local game = legion.install_metadata(paths.join(directory, "__Installer/installerdata.xml"))
    if not game then return false end
    local title = game.title ~= "" and game.title or paths.file_name(directory)
    if #game.executables == 0 then
        paths.offer_executables(directory, title, game.id)
    else
        for _, value in ipairs(game.executables) do
            local relative = value:gsub("^%[[Ii][Nn][Ss][Tt][Aa][Ll][Ll][Dd][Ii][Rr]%][/\\]*", "")
            local executable = paths.executable(directory, relative)
            if executable then legion.candidate(executable, title, game.id) end
        end
    end
    return true
end

return {
    scan = function()
        for _, root in ipairs(legion.roots()) do
            if not scan_install(root) then
                for _, child in ipairs(legion.list_files(root)) do
                    if paths.child(child) then scan_install(paths.join(root, child)) end
                end
            end
        end
    end,
}
