# Removes ztk from the agents and from this machine:
#
#   irm https://github.com/zerx-lab/ztk-cli/releases/latest/download/uninstall.ps1 | iex
#
# $env:ZTK_INSTALL_DIR  the folder it was installed in, %LOCALAPPDATA%\Programs\ztk by default

# A scope of its own: `iex` runs this in the user's session.
& {
    $ErrorActionPreference = 'Stop'

    $dir = if ($env:ZTK_INSTALL_DIR) { $env:ZTK_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA 'Programs\ztk' }
    $exe = Join-Path $dir 'ztk.exe'
    if (-not (Test-Path $exe)) { throw "ztk: there is no ztk.exe in $dir; set ZTK_INSTALL_DIR to the folder it is in" }
    $dir = (Get-Item $dir).FullName
    $exe = Join-Path $dir 'ztk.exe'

    # A hook left behind would call a program that is gone.
    & $exe uninstall
    if ($LASTEXITCODE -ne 0) { throw 'ztk: a hook could not be removed, so ztk stays; correct that file and try again' }

    # A program that is running cannot be deleted, but it can be moved out of the way.
    foreach ($file in @(Get-Item $exe) + @(Get-ChildItem $dir -Filter 'ztk.old-*.exe')) {
        $moved = Join-Path ([IO.Path]::GetTempPath()) "ztk-$([guid]::NewGuid()).exe"
        Move-Item $file.FullName $moved
        Remove-Item $moved -Force -ErrorAction SilentlyContinue
    }
    Write-Host "Removed $exe"

    # Other programs in the folder still need it on the PATH.
    if (-not (Get-ChildItem $dir -Force)) {
        Remove-Item $dir
        $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment', $true)
        $path = [string]$key.GetValue('Path', '', 'DoNotExpandEnvironmentNames')
        if (($path -split ';') -contains $dir) {
            $key.SetValue('Path', (($path -split ';' | Where-Object { $_ -ne $dir }) -join ';'), 'ExpandString')
            # Any change made this way tells running programs to read the variables again.
            [Environment]::SetEnvironmentVariable('ZTK_INSTALLER', $null, 'User')
            Write-Host "Removed $dir from your PATH"
        }
        $key.Close()
        $env:Path = ($env:Path -split ';' | Where-Object { $_ -ne $dir }) -join ';'
    }

    $records = if ($env:ZTK_HOME) { $env:ZTK_HOME } else { Join-Path $env:USERPROFILE '.ztk' }
    $settings = if ($env:XDG_CONFIG_HOME) { $env:XDG_CONFIG_HOME } else { Join-Path $env:USERPROFILE '.config' }
    Write-Host ''
    Write-Host 'Your records and settings are still here; delete these folders if you do not need them:'
    Write-Host "  $records"
    Write-Host "  $(Join-Path $settings 'ztk')"
}
