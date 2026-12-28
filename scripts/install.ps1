# Installs ztk on Windows, or updates it:
#
#   irm https://github.com/zerx-lab/ztk-cli/releases/latest/download/install.ps1 | iex
#
# $env:ZTK_INSTALL_DIR  folder for the program, %LOCALAPPDATA%\Programs\ztk by default
# $env:ZTK_RELEASE_URL  where to download from: another release, or a mirror

# A scope of its own: `iex` runs this in the user's session.
& {
    $ErrorActionPreference = 'Stop'
    # The progress bar slows downloads down in Windows PowerShell.
    $ProgressPreference = 'SilentlyContinue'
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

    if (-not [Environment]::Is64BitOperatingSystem) { throw 'ztk: there is no build for 32-bit Windows' }
    $release = if ($env:ZTK_RELEASE_URL) { $env:ZTK_RELEASE_URL } else { 'https://github.com/zerx-lab/ztk-cli/releases/latest/download' }
    $dir = if ($env:ZTK_INSTALL_DIR) { $env:ZTK_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA 'Programs\ztk' }
    # Windows on ARM runs this one too.
    $archive = 'ztk-x86_64-pc-windows-msvc.zip'

    $temp = Join-Path ([IO.Path]::GetTempPath()) "ztk-$([guid]::NewGuid())"
    New-Item -ItemType Directory $temp | Out-Null
    try {
        Write-Host "Downloading $archive"
        Invoke-WebRequest -UseBasicParsing "$release/$archive" -OutFile "$temp\$archive"
        Invoke-WebRequest -UseBasicParsing "$release/SHA256SUMS" -OutFile "$temp\SHA256SUMS"
        $line = Get-Content "$temp\SHA256SUMS" | Where-Object { ($_ -split '\s+')[1] -eq $archive }
        if (-not $line) { throw "ztk: SHA256SUMS does not list $archive" }
        if ((Get-FileHash "$temp\$archive" -Algorithm SHA256).Hash -ne ($line -split '\s+')[0]) {
            throw "ztk: the checksum of $archive is wrong; nothing was installed"
        }
        Expand-Archive "$temp\$archive" "$temp\files"

        $dir = (New-Item -ItemType Directory -Force $dir).FullName
        $exe = Join-Path $dir 'ztk.exe'
        # A program that is running cannot be replaced, but it can be renamed. The next update deletes it.
        if (Test-Path $exe) { Move-Item $exe (Join-Path $dir "ztk.old-$([guid]::NewGuid()).exe") }
        Move-Item "$temp\files\ztk.exe" $exe
        Get-ChildItem $dir -Filter 'ztk.old-*.exe' | Remove-Item -Force -ErrorAction SilentlyContinue
    } finally {
        Remove-Item $temp -Recurse -Force -ErrorAction SilentlyContinue
    }
    $version = & $exe --version
    if ($LASTEXITCODE -ne 0) { throw "ztk: $exe does not run on this machine" }
    Write-Host "Installed $version in $dir"

    # Read and written unexpanded, so entries such as %USERPROFILE%\bin stay as they are.
    $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment', $true)
    $path = [string]$key.GetValue('Path', '', 'DoNotExpandEnvironmentNames')
    if (($path -split ';') -notcontains $dir) {
        $new = if ($path) { "$dir;$path" } else { $dir }
        $key.SetValue('Path', $new, 'ExpandString')
        # Any change made this way tells running programs to read the variables again.
        [Environment]::SetEnvironmentVariable('ZTK_INSTALLER', $null, 'User')
        Write-Host "Added $dir to your PATH"
    }
    $key.Close()
    if (($env:Path -split ';') -notcontains $dir) { $env:Path = "$dir;$env:Path" }
    $first = (Get-Command ztk -CommandType Application | Select-Object -First 1).Source
    if ($first -ne $exe) { Write-Host "Note: ``ztk`` runs $first, which comes earlier on the PATH." }

    Write-Host ''
    Write-Host 'Next:'
    Write-Host '  ztk login      sign in to the ranking service'
    Write-Host '  ztk install    add ztk to the agents on this machine; again after an update'
}
