local paths = legion.include("lib/paths.lua")

return {
    scan = function()
        for _, game in ipairs(legion.registered_installs()) do
            if legion.approve_root(game.directory) then
                local title = paths.file_name(game.directory)
                local executable = game.executable and paths.executable(game.directory, game.executable)
                if executable then
                    legion.candidate(executable, title, game.id)
                elseif not game.executable then
                    paths.offer_executables(game.directory, title, game.id)
                end
            end
        end
    end,
}
