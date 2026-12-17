local function mode_label(mode)
    if mode == "quiet" then
        return "安静模式"
    elseif mode == "performance" then
        return "野兽模式"
    elseif mode == "balanced" then
        return "均衡模式"
    end
    return "未知"
end

return {
    render_ui = function(state)
        local current_mode = state.performance_mode or "balanced"
        local conservation = state.battery_conservation == true
        return {
            {
                id = "main",
                slot = "sidebar",
                title = "快捷控制",
                icon = "sliders",
                controls = {
                    {
                        kind = "badge",
                        id = "status",
                        label = "当前：" .. mode_label(current_mode),
                        tone = "accent",
                    },
                    {
                        kind = "select",
                        id = "performance_mode",
                        label = "性能模式",
                        value = current_mode,
                        options = {
                            { value = "quiet", label = "安静" },
                            { value = "balanced", label = "均衡" },
                            { value = "performance", label = "野兽" },
                        },
                    },
                    {
                        kind = "toggle",
                        id = "conservation",
                        label = "电池养护",
                        value = conservation,
                    },
                    {
                        kind = "button",
                        id = "one_click_quiet",
                        label = "一键安静",
                    },
                },
            },
            {
                id = "summary",
                slot = "dashboard",
                title = "快捷控制",
                controls = {
                    {
                        kind = "toggle",
                        id = "dash_conservation",
                        label = "电池养护",
                        value = conservation,
                    },
                    {
                        kind = "button",
                        id = "dash_quiet",
                        label = "切换安静模式",
                    },
                },
            },
        }
    end,
    on_ui_action = function(control_id, value, _state, _view_id)
        if control_id == "conservation" or control_id == "dash_conservation" then
            legion.set_conservation(value == true)
        elseif control_id == "performance_mode" then
            legion.set_performance(value)
        elseif control_id == "one_click_quiet" then
            legion.set_performance("quiet")
            legion.set_conservation(true)
        elseif control_id == "dash_quiet" then
            legion.set_performance("quiet")
        end
    end,
}
