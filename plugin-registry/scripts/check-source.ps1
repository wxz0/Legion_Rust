[CmdletBinding()]
param([string]$LuaCompiler = 'luac5.4', [string]$Python = 'python3')

. "$PSScriptRoot/registry.ps1"
foreach ($tier in 'official','community') {
    foreach ($plugin in (Get-ChildItem "$PSScriptRoot/../plugins/$tier" -Directory)) {
        & $Python "$PSScriptRoot/check-manifest.py" $plugin.FullName $tier
        $files = Get-PluginFiles $plugin.FullName
        foreach ($name in $files.Keys) {
            if ($name.EndsWith('.lua')) { & $LuaCompiler -p $files[$name] }
        }
    }
}
