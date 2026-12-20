# Exercise native entry points in an isolated profile using only the app's screenshot mode.
param(
    [string]$OutputRoot = [System.IO.Path]::GetTempPath(),
    [switch]$Online,
    [switch]$ReadDrivers,
    [switch]$Release
)
$ErrorActionPreference = 'Stop'
$build = if ($Release) { 'release' } else { 'debug' }
$exe = (Resolve-Path "$PSScriptRoot\..\target\$build\zanes-utilities.exe").Path
$root = Join-Path $OutputRoot ("zu-smoke-" + [guid]::NewGuid().ToString('N'))
$profileDir = Join-Path $root 'profile'
$games = Join-Path $root 'stores'
$media = Join-Path $root 'media'
New-Item -ItemType Directory -Path $profileDir, "$games\steamapps", "$games\Manifests", $media | Out-Null
Write-Output $root
Set-Content -LiteralPath "$games\steamapps\appmanifest_101.acf" -Encoding ascii -Value '"AppState" { "appid" "101" "name" "Steam test fixture" "installdir" "Test" }'
Set-Content -LiteralPath "$games\Manifests\sample.item" -Encoding ascii -Value '{"DisplayName":"Epic test fixture","AppName":"Example","CatalogItemId":"1234"}'
Set-Content -LiteralPath "$root\example.txt" -Encoding ascii -Value 'Temporary test file'
$cases = [ordered]@{
    home='--page home'
    chat='--page chat --chat settings'
    library="--page library --library-dir ""$games"""
    crash="--page crash --scan ""$PSScriptRoot\fixtures\ue-crash.xml"" --scan ""$PSScriptRoot\fixtures\dump-write-in-nvidia.dmp"""
    history='--page history --compare'
    optimizer="--page optimizer --opt-specs ""$PSScriptRoot\fixtures\optimizer-pc.json"""
    media='--page media'
    drivers='--page drivers --driver-tab demo'
    phone='--page phone'
    shredder="--page shred --shred-add ""$root\example.txt"" --shred-ask"
    vault='--page vault'
    ssh='--page ssh'
    lock='--page settings --section lock'
    data='--page settings --section data'
    shortcuts='--page settings --section fmhy'
    blocker='--page settings --section blocker'
    diagnostics='--page settings --section diagnostics'
    settings='--page settings --skin bridge --still'
}
$encoder = Join-Path (Split-Path -Parent $exe) 'ffmpeg.exe'
if (!(Test-Path -LiteralPath $encoder)) { $encoder = "$PSScriptRoot\..\tools\ffmpeg.exe" }
if (Test-Path -LiteralPath $encoder) {
    & $encoder -nostdin -loglevel error -f lavfi -i 'color=c=navy:s=320x240:r=12:d=6' -c:v libx264 -pix_fmt yuv420p "$media\sample.mp4"
    if ($LASTEXITCODE) { throw 'FFmpeg fixture generation failed' }
    $cases['local-player']="--video ""$media\sample.mp4"""
}
if ($Online) {
    $cases['games']='--page games'
    $cases['fmhy']='--page fmhy'
}
if ($ReadDrivers) {
    $cases['inventory']='--page drivers --driver-tab installed'
}
$failed = @()
foreach ($case in $cases.GetEnumerator()) {
    $name=$case.Key
    $target=Join-Path $root "$name.png"
    # A saved search for Steam or Epic triggers another scan on startup. Keep those
    # markers out of later previews, which don't have the fake store paths.
    $data = if ($name -eq 'library') { Join-Path $root 'library-profile' } else { $profileDir }
    $arguments = $case.Value + " --art off --data-dir ""$data"" --screenshot ""$target"""
    $p=Start-Process -WindowStyle Hidden -FilePath $exe -ArgumentList $arguments -PassThru -RedirectStandardError "$root\$name.err" -RedirectStandardOutput "$root\$name.log"
    if (!$p.WaitForExit(120000)) { $p.Kill(); $p.WaitForExit() }
    $p.Refresh()
    $log = [string](Get-Content -LiteralPath "$root\$name.log" -Raw)
    $route = switch ($name) {
        'local-player' { 'Media' }
        'games' { 'WebGames' }
        'inventory' { 'Drivers' }
        { $_ -in 'lock','data','shortcuts','blocker','diagnostics' } { 'Settings' }
        default { $name }
    }
    $ready = $log -match "preview $route games="
    $sections = @{ lock='AppLock'; data='DataProtection'; shortcuts='Fmhy'; blocker='Blocker'; diagnostics='Diagnostics'; settings='Appearance' }
    if ($sections.ContainsKey($name)) { $ready = $ready -and $log.Contains("section=$($sections[$name]) ") }
    if ($name -eq 'library') { $ready = $ready -and $log.Contains('library=2 ') }
    else { $ready = $ready -and $log.Contains('library=0 ') }
    if ($name -eq 'inventory') { $ready = $ready -and $log -match 'installed drivers=[1-9]' }
    if ($name -in 'crash','history') { $ready = $ready -and $log -match 'scans=2\b' }
    if ($name -eq 'local-player') { $ready = $ready -and $log.Contains('media playing') -and !$log.Contains('media error') }
    if ($name -eq 'fmhy') { $ready = $ready -and $log.Contains('FMHY navigation true') }
    if ($name -eq 'games') { $ready = $ready -and $log -match 'games=[1-9]' }
    if (!$ready -or $p.ExitCode -ne 0 -or !(Test-Path -LiteralPath $target -PathType Leaf) -or (Get-Item -LiteralPath $target).Length -lt 10000) {
        $failed+=$name
        Write-Output "$name failed"
        Write-Output $log
        Get-Content -LiteralPath "$root\$name.err" -Tail 3
    } else { Write-Output "$name OK" }
}
if (!(Test-Path -LiteralPath "$root\example.txt")) { throw 'The shredder preview must leave its input intact.' }
if ($failed.Count) { throw "Failed previews: $($failed -join ', ')" }
