return function(event, state)
    if event == "on_battery" and state.performance_mode ~= "quiet" then
        legion.set_performance("quiet")
    end
end
