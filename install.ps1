# Installs the latest ahi release for the current user, or updates it, without
# administrator rights. Run in PowerShell:
#   curl.exe -fsSL https://raw.githubusercontent.com/Jaeyong-Cho/ahi/release/install.ps1 | Out-String | iex

# One block, so that a download that is cut off runs nothing, and no name is left in the session.
& {
    param([string]$From)
    $ErrorActionPreference = 'Stop'

    $programs = 'ahi-app', 'ahi-cli'
    $directory = Join-Path $env:LOCALAPPDATA 'Programs\ahi'
    [void][IO.Directory]::CreateDirectory($directory)

    Write-Host 'Downloading ahi...'
    # Where each program that was there went.
    $aside = @{}
    $placed = @()
    $installed = $false
    try {
        # All of them before anything changes, so that the installed ones are of one version.
        foreach ($name in $programs) {
            # What curl says goes into the message, which is then the one line of the failure.
            $said = curl.exe -fsSL --stderr - --speed-limit 1 --speed-time 60 -o (Join-Path $directory "$name.new") "$From/$name-windows-x64.exe"
            if ($LASTEXITCODE -ne 0) { throw "The download failed, so nothing was installed. $said" }
        }
        # Windows lets a running exe be renamed, not overwritten. One set aside earlier may still
        # run and keep its name.
        Remove-Item -Path (Join-Path $directory '*.old') -Force -ErrorAction SilentlyContinue
        # With `ahi`, the one program of 0.5.0 and older, which would open a window of that version.
        foreach ($name in @('ahi') + $programs) {
            $program = Join-Path $directory "$name.exe"
            if (-not (Test-Path -LiteralPath $program)) { continue }
            $old = Join-Path $directory "$name.old"
            if (Test-Path -LiteralPath $old) { $old = Join-Path $directory "$([guid]::NewGuid()).old" }
            Move-Item -LiteralPath $program -Destination $old
            $aside[$program] = $old
        }
        foreach ($name in $programs) {
            $program = Join-Path $directory "$name.exe"
            Move-Item -LiteralPath (Join-Path $directory "$name.new") -Destination $program
            $placed += $program
        }
        $installed = $true
    }
    finally {
        if (-not $installed) {
            foreach ($program in $placed) { Remove-Item -LiteralPath $program -Force }
            foreach ($program in $aside.Keys) { Move-Item -LiteralPath $aside[$program] -Destination $program }
        }
        foreach ($name in $programs) {
            Remove-Item -LiteralPath (Join-Path $directory "$name.new") -Force -ErrorAction SilentlyContinue
        }
    }

    Write-Host "Installed ahi in $directory"
    try {
        $link = Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs\ahi.lnk'
        [void][IO.Directory]::CreateDirectory((Split-Path $link))
        $shortcut = (New-Object -ComObject WScript.Shell).CreateShortcut($link)
        $shortcut.TargetPath = Join-Path $directory 'ahi-app.exe'
        $shortcut.Save()
        Write-Host 'Start it from the Start menu.'
    }
    catch {
        # The app is installed. The object cannot save some paths outside the ANSI code page.
        Write-Warning "No Start menu shortcut was made: $($_.Exception.Message)"
    }
} 'https://github.com/Jaeyong-Cho/ahi/releases/latest/download'
