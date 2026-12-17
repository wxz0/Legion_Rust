local paths = legion.include("lib/paths.lua")

return {
    scan = function()
        for _, root in ipairs(legion.roots()) do
            for _, name in ipairs(legion.list_files(root)) do
                if paths.child(name) and name:lower():sub(-5) == ".item" then
                    local game = legion.install_metadata(paths.join(root, name))
                    if game then
                        local executable = paths.executable(game.directory, game.executables[1])
                        if executable and legion.approve_root(game.directory) then
                            legion.candidate(executable, game.title, game.id)
                        end
                    end
                end
            end
        end
    end,
}
