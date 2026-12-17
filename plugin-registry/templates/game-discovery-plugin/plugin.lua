return function(source)
    if source ~= "custom_dir" then return end
    for _, root in ipairs(legion.roots()) do
        for _, name in ipairs(legion.list_files(root)) do
            if name:lower():sub(-4) == ".exe" then
                legion.candidate(root .. "/" .. name, name:sub(1, -5))
            end
        end
    end
end
