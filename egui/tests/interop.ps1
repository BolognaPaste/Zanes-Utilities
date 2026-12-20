# Compare against the last pre-cleanup revision without shipping the previous desktop app.
# Requires a full Git checkout and Node. The SSH peer runs on loopback and stores files in memory.
$ErrorActionPreference = 'Stop'
$revision = '1e3157035fded9c5cdaa68514bc5b2fa5320ced6'
$repo = (Resolve-Path "$PSScriptRoot\..\..").Path
$temp = [IO.Path]::GetFullPath([IO.Path]::GetTempPath())
$work = Join-Path $temp ("zu-interop-" + [guid]::NewGuid().ToString('N'))
$oldFixtures = $env:ZU_COMPAT_FIXTURES
$oldNodePath = $env:NODE_PATH
New-Item -ItemType Directory -Path $work | Out-Null
Push-Location "$repo\egui"
try {
    $archive = Join-Path $work 'reference.zip'
    $reference = @(
        'chat-core.js', 'chat-server.js', 'chat-remote.js', 'secure-store.js', 'keystore.js',
        'lock-ipc.js', 'vault-ipc.js', 'egui/tests/fixtures/chat-interop.js',
        'egui/tests/fixtures/lock-interop.js', 'egui/tests/fixtures/protect-interop.js',
        'egui/tests/fixtures/vault-interop.js'
    )
    git -C $repo archive --format=zip "--output=$archive" $revision -- @reference
    if ($LASTEXITCODE) { throw 'Reference commit unavailable. Use a full checkout of the project history.' }
    Expand-Archive -LiteralPath $archive -DestinationPath $work
    $env:ZU_COMPAT_FIXTURES = Join-Path $work 'egui\tests\fixtures'
    npm.cmd install --prefix $work --ignore-scripts --no-audit --no-fund --no-package-lock --prefer-offline ssh2@1.17.0
    if ($LASTEXITCODE) { throw 'Could not install the isolated SSH test fixture.' }
    $env:NODE_PATH = Join-Path $work 'node_modules'
    cargo test --locked --test chat --test lock --test protect --test vault --test ssh -- --ignored electron_app localhost_terminal_and_file_transfers
    if ($LASTEXITCODE) { throw 'Compatibility tests failed.' }
} finally {
    Pop-Location
    $env:ZU_COMPAT_FIXTURES = $oldFixtures
    $env:NODE_PATH = $oldNodePath
    $dir = Get-Item -LiteralPath $work
    if ($dir.Parent.FullName.TrimEnd('\') -eq $temp.TrimEnd('\') -and $dir.Name -match '^zu-interop-[0-9a-f]{32}$' -and !($dir.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        Remove-Item -LiteralPath $dir.FullName -Recurse -Force
    }
}
