local steam = {}
local backslash = string.char(92)

local function parse(text)
    if text == nil then
        return nil
    end
    if text:sub(1, 3) == string.char(239, 187, 191) then
        text = text:sub(4)
    end
    local cursor, tokens = 1, 0
    local function token()
        while true do
            local _, ending = text:find("^%s*", cursor)
            cursor = ending + 1
            if text:sub(cursor, cursor + 1) ~= "//" then
                break
            end
            cursor = (text:find(string.char(10), cursor + 2, true) or #text) + 1
        end
        tokens = tokens + 1
        if tokens > 25000 then
            return "invalid"
        end
        local head = text:sub(cursor, cursor)
        cursor = cursor + 1
        if head == "{" or head == "}" or head == "" then
            return head
        end
        if head ~= '"' then
            return "invalid"
        end
        local pieces = {}
        while cursor <= #text do
            local char = text:sub(cursor, cursor)
            cursor = cursor + 1
            if char == '"' then
                return "text", table.concat(pieces)
            end
            if char == backslash then
                local next_char = text:sub(cursor, cursor)
                if next_char == backslash or next_char == '"' then
                    char = next_char
                    cursor = cursor + 1
                end
            end
            pieces[#pieces + 1] = char
        end
        return "invalid"
    end

    local function object(depth)
        if depth > 16 then
            return nil
        end
        local result = {}
        while true do
            local kind, key = token()
            if (depth == 0 and kind == "") or (depth > 0 and kind == "}") then
                return result
            end
            if kind ~= "text" then
                return nil
            end
            local field_type, value = token()
            if field_type == "{" then
                value = object(depth + 1)
                if value == nil then
                    return nil
                end
            elseif field_type ~= "text" then
                return nil
            end
            local field = key:lower()
            if result[field] ~= nil then
                return nil
            end
            result[field] = value
        end
    end
    return object(0)
end

local function scan_manifest(apps, name)
    local id = name:match("^appmanifest_(%d+)%.acf$")
    if id == nil then
        return
    end
    local document = parse(legion.read_text(apps .. "/" .. name))
    local state = document and document.appstate
    if type(state) ~= "table" or state.appid ~= id or type(state.installdir) ~= "string" then
        return
    end
    local install = state.installdir
    if install == "" or install == "." or install == ".." or install:find("[/:%c]")
        or install:find(backslash, 1, true) then
        return
    end
    local flags = tonumber(state.stateflags)
    if flags == nil or math.type(flags) ~= "integer" or flags & 4 == 0 then
        return
    end
    local game = apps .. "/common/" .. install
    local title = type(state.name) == "string" and state.name or install
    if id == "594650" and legion.candidate(game .. "/bin/win_x64/HuntGame.exe", title, id) then
        return
    end
    local stem = title:gsub("[^%w_. -]", "")
    if stem ~= "" and legion.candidate(game .. "/" .. stem .. ".exe", title, id) then
        return
    end
    for _, directory in ipairs({ game, game .. "/Binaries/Win64", game .. "/bin/Win64" }) do
        for _, file in ipairs(legion.list_files(directory)) do
            local lower = file:lower()
            if lower:match("%.exe$") and not lower:match("^unins") and not lower:match("^crash")
                and not lower:match("setup") and not lower:match("redist") then
                legion.candidate(directory .. "/" .. file, title, id)
            end
        end
    end
end

function steam.scan()
    local libraries, seen = {}, {}
    local function add(path)
        local key = path:gsub(backslash, "/"):gsub("/+$", ""):lower()
        if not seen[key] then
            seen[key] = true
            libraries[#libraries + 1] = path
        end
    end
    for _, root in ipairs(legion.roots()) do
        add(root)
        local file = parse(legion.read_text(root .. "/steamapps/libraryfolders.vdf"))
        if file and type(file.libraryfolders) == "table" then
            for slot, entry in pairs(file.libraryfolders) do
                local path = type(entry) == "table" and entry.path or entry
                if slot:match("^%d+$") and type(path) == "string" and legion.approve_root(path) then
                    add(path)
                end
            end
        end
    end
    table.sort(libraries)
    for _, library in ipairs(libraries) do
        local apps = library .. "/steamapps"
        for _, file in ipairs(legion.list_files(apps)) do
            scan_manifest(apps, file)
        end
    end
end

return steam
