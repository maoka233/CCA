# Read registered shortcuts only. Do not launch, save, repair or modify any shortcut.
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = New-Object System.Text.UTF8Encoding($false)
$roots = @(
    [Environment]::GetFolderPath('Programs'),
    [Environment]::GetFolderPath('CommonPrograms'),
    [Environment]::GetFolderPath('DesktopDirectory'),
    [Environment]::GetFolderPath('CommonDesktopDirectory')
) | Where-Object { $_ -and (Test-Path -LiteralPath $_ -PathType Container) } | Select-Object -Unique
$targets = @()
$shell = New-Object -ComObject WScript.Shell
try {
    foreach ($root in $roots) {
        $links = Get-ChildItem -LiteralPath $root -Filter '*Codex*.lnk' -Recurse -File -ErrorAction SilentlyContinue | Sort-Object FullName
        foreach ($link in $links) {
            $shortcut = $null
            try {
                $shortcut = $shell.CreateShortcut($link.FullName)
                $target = [Environment]::ExpandEnvironmentVariables($shortcut.TargetPath)
                # Return stale targets too: Rust can locate a newer complete build in the same cache.
                if ($target -and [IO.Path]::GetFileName($target) -in @('ChatGPT.exe', 'Codex.exe')) {
                    $targets += $target
                }
            } catch { } finally {
                if ($null -ne $shortcut) { [void][Runtime.InteropServices.Marshal]::FinalReleaseComObject($shortcut) }
            }
        }
    }
} finally {
    [void][Runtime.InteropServices.Marshal]::FinalReleaseComObject($shell)
}
$result = @($targets | Select-Object -Unique)
ConvertTo-Json -InputObject $result -Compress
